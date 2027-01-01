use rusqlite::{params, Connection, OptionalExtension};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
    pub db_path: PathBuf,
    pub db_dir: PathBuf,
}

#[derive(Debug, Clone)]
pub struct DbError(pub String);

impl std::fmt::Display for DbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for DbError {}

impl From<rusqlite::Error> for DbError {
    fn from(err: rusqlite::Error) -> Self {
        Self(err.to_string())
    }
}

impl From<std::io::Error> for DbError {
    fn from(err: std::io::Error) -> Self {
        Self(err.to_string())
    }
}

fn configure_connection(conn: &Connection) -> Result<(), rusqlite::Error> {
    conn.busy_timeout(Duration::from_millis(10_000))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;",
    )?;
    Ok(())
}

impl Database {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, DbError> {
        let db_path = path.into();
        let db_dir = db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));

        if !db_dir.exists() {
            fs::create_dir_all(&db_dir)?;
        }

        let conn = Connection::open(&db_path)?;
        configure_connection(&conn)?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path,
            db_dir,
        })
    }

    pub async fn run<F, T>(&self, f: F) -> Result<T, DbError>
    where
        F: FnOnce(&Connection) -> Result<T, DbError> + Send + 'static,
        T: Send + 'static,
    {
        let conn_arc = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn_arc
                .lock()
                .map_err(|_| DbError("Database mutex poisoned".to_string()))?;
            f(&guard)
        })
        .await
        .map_err(|e| DbError(format!("Blocking DB task failed: {e}")))?
    }

    pub async fn with_transaction<F, T>(&self, f: F) -> Result<T, DbError>
    where
        F: FnOnce(&Connection) -> Result<T, DbError> + Send + 'static,
        T: Send + 'static,
    {
        let conn_arc = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn_arc
                .lock()
                .map_err(|_| DbError("Database mutex poisoned".to_string()))?;
            guard.execute_batch("BEGIN IMMEDIATE")?;
            match f(&guard) {
                Ok(val) => {
                    guard.execute_batch("COMMIT")?;
                    Ok(val)
                }
                Err(err) => {
                    let _ = guard.execute_batch("ROLLBACK");
                    Err(err)
                }
            }
        })
        .await
        .map_err(|e| DbError(format!("Blocking DB tx task failed: {e}")))?
    }

    pub async fn init_schema(&self) -> Result<(), DbError> {
        self.run(init_schema_sync).await
    }

    pub async fn create_vacuum_backup(&self, dest_path: PathBuf) -> Result<(), DbError> {
        self.run(move |conn| {
            if let Some(parent) = dest_path.parent() {
                if !parent.exists() {
                    fs::create_dir_all(parent)?;
                }
            }
            let escaped = dest_path.to_string_lossy().replace('\'', "''");
            conn.execute_batch(&format!("VACUUM INTO '{escaped}'"))?;
            Ok(())
        })
        .await
    }

    /// Atomic SQLite restore mirroring `replaceDatabaseFromStaging` in `app/backend/src/database/db.ts`:
    /// path containment check, optional emergency backup, WAL checkpoint, close, sidecar cleanup,
    /// swap, reopen, integrity check, and automatic rollback on error.
    pub async fn replace_database_from_staging(
        &self,
        staging_path: PathBuf,
        emergency_backup_path: Option<PathBuf>,
    ) -> Result<(), DbError> {
        let resolved_db_dir = fs::canonicalize(&self.db_dir)?;
        let resolved_staging = fs::canonicalize(&staging_path)
            .map_err(|_| DbError("El archivo temporal de restauración no existe.".to_string()))?;

        if !resolved_staging.starts_with(&resolved_db_dir) {
            return Err(DbError(
                "El archivo temporal de restauración está fuera del directorio permitido."
                    .to_string(),
            ));
        }

        let db_path = self.db_path.clone();
        let db_dir = self.db_dir.clone();
        let conn_arc = Arc::clone(&self.conn);

        tokio::task::spawn_blocking(move || {
            let mut guard = conn_arc
                .lock()
                .map_err(|_| DbError("Database mutex poisoned".to_string()))?;

            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            let file_name = db_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "database.sqlite".to_string());
            let rollback_path = db_dir.join(format!("{file_name}.rollback-{}-{ts}", std::process::id()));

            let result = (|| -> Result<(), DbError> {
                if let Some(backup_path) = emergency_backup_path.as_ref() {
                    if db_path.exists() {
                        if let Some(parent) = backup_path.parent() {
                            if !parent.exists() {
                                fs::create_dir_all(parent)?;
                            }
                        }
                        let escaped = backup_path.to_string_lossy().replace('\'', "''");
                        guard.execute_batch(&format!("VACUUM INTO '{escaped}'"))?;
                    }
                }

                let _: Option<i64> = guard
                    .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
                    .optional()?;

                // Replace connection handle with in-memory dummy so the file handle is released before rename.
                let mem_conn = Connection::open_in_memory()?;
                let old_conn = std::mem::replace(&mut *guard, mem_conn);
                if let Err((_, err)) = old_conn.close() {
                    return Err(DbError(format!("No se pudo cerrar la BD actual: {err}")));
                }

                let mut original_moved = false;
                let mut replacement_moved = false;

                let swap_res = (|| -> Result<(), DbError> {
                    remove_sidecars(&db_path)?;

                    if db_path.exists() {
                        fs::rename(&db_path, &rollback_path)?;
                        original_moved = true;
                    }

                    fs::rename(&resolved_staging, &db_path)?;
                    replacement_moved = true;

                    let reopened = Connection::open(&db_path)?;
                    configure_connection(&reopened)?;
                    let integrity: String = reopened
                        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
                        .unwrap_or_default();
                    if integrity.to_lowercase() != "ok" {
                        let _ = reopened.close();
                        return Err(DbError(
                            "La base restaurada no superó la verificación de integridad."
                                .to_string(),
                        ));
                    }

                    *guard = reopened;
                    let _ = fs::remove_file(&rollback_path);
                    Ok(())
                })();

                if let Err(err) = swap_res {
                    let temp = Connection::open_in_memory()?;
                    let broken = std::mem::replace(&mut *guard, temp);
                    let _ = broken.close();

                    if replacement_moved {
                        let _ = fs::remove_file(&db_path);
                        let _ = remove_sidecars(&db_path);
                    }
                    if original_moved && rollback_path.exists() {
                        fs::rename(&rollback_path, &db_path)?;
                    }
                    if db_path.exists() {
                        let restored = Connection::open(&db_path)?;
                        configure_connection(&restored)?;
                        *guard = restored;
                    }
                    return Err(err);
                }

                Ok(())
            })();

            let _ = fs::remove_file(&resolved_staging);
            result
        })
        .await
        .map_err(|e| DbError(format!("Blocking restore task failed: {e}")))?
    }
}

fn remove_sidecars(db_path: &Path) -> Result<(), DbError> {
    for suffix in ["-wal", "-shm"] {
        let sidecar = PathBuf::from(format!("{}{}", db_path.to_string_lossy(), suffix));
        if sidecar.exists() {
            fs::remove_file(&sidecar)?;
        }
    }
    Ok(())
}

fn ensure_column(conn: &Connection, table: &str, column: &str, col_def: &str) -> Result<(), DbError> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let existing: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .filter_map(Result::ok)
        .collect();
    if !existing.iter().any(|c| c == column) {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {col_def}"),
            [],
        )?;
    }
    Ok(())
}

pub fn init_schema_sync(conn: &Connection) -> Result<(), DbError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS anime (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            external_id INTEGER,
            mal_id INTEGER,
            source TEXT,
            title TEXT NOT NULL,
            title_romaji TEXT,
            title_english TEXT,
            title_japanese TEXT,
            synopsis TEXT,
            year INTEGER,
            season TEXT,
            status TEXT,
            type TEXT,
            episodes INTEGER,
            duration INTEGER,
            score REAL,
            popularity INTEGER,
            cover_image TEXT,
            banner_image TEXT,
            studio TEXT,
            source_material TEXT,
            age_rating TEXT,
            start_date TEXT,
            end_date TEXT,
            official_url TEXT,
            created_at TEXT DEFAULT CURRENT_TIMESTAMP,
            updated_at TEXT DEFAULT CURRENT_TIMESTAMP
        );

        CREATE TABLE IF NOT EXISTS anime_episode_sources (
            anime_id INTEGER NOT NULL,
            provider_id TEXT NOT NULL,
            external_key TEXT NOT NULL,
            source_title TEXT NOT NULL,
            source_url TEXT NOT NULL,
            verified_at TEXT DEFAULT CURRENT_TIMESTAMP,
            created_at TEXT DEFAULT CURRENT_TIMESTAMP,
            updated_at TEXT DEFAULT CURRENT_TIMESTAMP,
            PRIMARY KEY (anime_id, provider_id),
            FOREIGN KEY (anime_id) REFERENCES anime(id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS genres (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT UNIQUE NOT NULL
        );

        CREATE TABLE IF NOT EXISTS anime_genres (
            anime_id INTEGER,
            genre_id INTEGER,
            PRIMARY KEY (anime_id, genre_id),
            FOREIGN KEY (anime_id) REFERENCES anime(id) ON DELETE CASCADE,
            FOREIGN KEY (genre_id) REFERENCES genres(id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS user_list (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            anime_id INTEGER UNIQUE,
            watch_status TEXT NOT NULL,
            favorite INTEGER DEFAULT 0,
            user_score INTEGER DEFAULT 0,
            episodes_watched INTEGER DEFAULT 0,
            notes TEXT,
            started_at TEXT,
            completed_at TEXT,
            created_at TEXT DEFAULT CURRENT_TIMESTAMP,
            updated_at TEXT DEFAULT CURRENT_TIMESTAMP,
            FOREIGN KEY (anime_id) REFERENCES anime(id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS sources (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT UNIQUE NOT NULL,
            base_url TEXT,
            type TEXT,
            enabled INTEGER DEFAULT 1,
            rate_limit INTEGER DEFAULT 1000,
            last_sync TEXT
        );

        CREATE TABLE IF NOT EXISTS scraping_logs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            source TEXT,
            action TEXT,
            status TEXT,
            message TEXT,
            created_at TEXT DEFAULT CURRENT_TIMESTAMP
        );

        CREATE TABLE IF NOT EXISTS chat_messages (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            role TEXT NOT NULL,
            content TEXT NOT NULL,
            visual_data TEXT,
            action TEXT,
            created_at TEXT DEFAULT CURRENT_TIMESTAMP
        );

        CREATE TABLE IF NOT EXISTS bot_memory (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL,
            updated_at TEXT DEFAULT CURRENT_TIMESTAMP
        );

        CREATE TABLE IF NOT EXISTS ai_settings (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL,
            updated_at TEXT DEFAULT CURRENT_TIMESTAMP
        );

        CREATE TABLE IF NOT EXISTS assistant_prompt_runs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_prompt TEXT,
            model_response_raw TEXT,
            model_response_parsed TEXT,
            detected_intent TEXT,
            nlp_engine TEXT DEFAULT 'regex',
            selected_tool TEXT,
            tool_params TEXT,
            requires_confirmation INTEGER,
            execution_status TEXT,
            execution_result TEXT,
            latency_ms INTEGER,
            error_message TEXT,
            created_at TEXT DEFAULT CURRENT_TIMESTAMP
        );

        CREATE TABLE IF NOT EXISTS assistant_memory (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            key TEXT UNIQUE NOT NULL,
            value TEXT NOT NULL,
            category TEXT,
            source TEXT,
            confidence INTEGER DEFAULT 100,
            created_at TEXT DEFAULT CURRENT_TIMESTAMP,
            updated_at TEXT DEFAULT CURRENT_TIMESTAMP
        );

        CREATE TABLE IF NOT EXISTS watched_episodes (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            anime_id INTEGER,
            episode_number INTEGER,
            watched_at TEXT DEFAULT CURRENT_TIMESTAMP,
            UNIQUE(anime_id, episode_number),
            FOREIGN KEY (anime_id) REFERENCES anime(id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS anime_relations (
            anime_id INTEGER,
            related_external_id INTEGER,
            relation_type TEXT,
            title TEXT,
            format TEXT,
            type TEXT,
            status TEXT,
            cover_image TEXT,
            PRIMARY KEY (anime_id, related_external_id),
            FOREIGN KEY (anime_id) REFERENCES anime(id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS anime_translations (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            anime_id INTEGER,
            entity_key TEXT NOT NULL,
            field TEXT NOT NULL,
            source_language TEXT DEFAULT 'auto',
            target_language TEXT NOT NULL,
            source_hash TEXT NOT NULL,
            source_text TEXT NOT NULL,
            translated_text TEXT NOT NULL,
            provider TEXT NOT NULL,
            status TEXT DEFAULT 'translated',
            error_message TEXT,
            created_at TEXT DEFAULT CURRENT_TIMESTAMP,
            updated_at TEXT DEFAULT CURRENT_TIMESTAMP,
            UNIQUE(entity_key, field, target_language, source_hash),
            FOREIGN KEY (anime_id) REFERENCES anime(id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS manga (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            external_id INTEGER,
            mal_id INTEGER,
            source TEXT,
            title TEXT NOT NULL,
            title_romaji TEXT,
            title_english TEXT,
            title_japanese TEXT,
            synopsis TEXT,
            year INTEGER,
            status TEXT,
            format TEXT,
            chapters INTEGER,
            volumes INTEGER,
            score REAL,
            popularity INTEGER,
            cover_image TEXT,
            banner_image TEXT,
            author TEXT,
            artist TEXT,
            start_date TEXT,
            end_date TEXT,
            official_url TEXT,
            is_adult INTEGER DEFAULT 0,
            created_at TEXT DEFAULT CURRENT_TIMESTAMP,
            updated_at TEXT DEFAULT CURRENT_TIMESTAMP
        );

        CREATE TABLE IF NOT EXISTS manga_genres (
            manga_id INTEGER,
            genre_id INTEGER,
            PRIMARY KEY (manga_id, genre_id),
            FOREIGN KEY (manga_id) REFERENCES manga(id) ON DELETE CASCADE,
            FOREIGN KEY (genre_id) REFERENCES genres(id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS manga_user_list (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            manga_id INTEGER UNIQUE,
            read_status TEXT NOT NULL,
            favorite INTEGER DEFAULT 0,
            user_score REAL DEFAULT 0,
            chapters_read INTEGER DEFAULT 0,
            volumes_read INTEGER DEFAULT 0,
            notes TEXT,
            started_at TEXT,
            completed_at TEXT,
            created_at TEXT DEFAULT CURRENT_TIMESTAMP,
            updated_at TEXT DEFAULT CURRENT_TIMESTAMP,
            FOREIGN KEY (manga_id) REFERENCES manga(id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS manga_chapters (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            manga_id INTEGER,
            source TEXT NOT NULL,
            source_chapter_id TEXT,
            chapter_number REAL,
            title TEXT,
            url TEXT,
            language TEXT DEFAULT 'es',
            scanlator TEXT,
            published_at TEXT,
            created_at TEXT DEFAULT CURRENT_TIMESTAMP,
            UNIQUE(manga_id, source, source_chapter_id, language),
            FOREIGN KEY (manga_id) REFERENCES manga(id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS manga_sources (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT UNIQUE NOT NULL,
            base_url TEXT,
            language TEXT DEFAULT 'multi',
            type TEXT DEFAULT 'metadata',
            enabled INTEGER DEFAULT 0,
            risk_level TEXT DEFAULT 'medium',
            rate_limit INTEGER DEFAULT 3000,
            last_sync TEXT
        );

        CREATE TABLE IF NOT EXISTS manga_source_links (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            manga_id INTEGER NOT NULL,
            source TEXT NOT NULL,
            external_id TEXT NOT NULL,
            title TEXT NOT NULL,
            source_url TEXT,
            is_primary INTEGER DEFAULT 0,
            created_at TEXT DEFAULT CURRENT_TIMESTAMP,
            updated_at TEXT DEFAULT CURRENT_TIMESTAMP,
            UNIQUE(manga_id, source),
            FOREIGN KEY (manga_id) REFERENCES manga(id) ON DELETE CASCADE
        );",
    )?;

    // Idempotent column migrations matching db.ts
    ensure_column(conn, "anime", "mal_id", "INTEGER")?;
    ensure_column(conn, "anime", "animeav1_slug", "TEXT")?;
    ensure_column(conn, "anime", "tioanime_slug", "TEXT")?;
    ensure_column(conn, "anime", "jkanime_slug", "TEXT")?;
    ensure_column(conn, "anime", "animeflv_slug", "TEXT")?;
    ensure_column(conn, "anime", "is_adult", "INTEGER DEFAULT 0")?;
    ensure_column(conn, "chat_messages", "visual_data", "TEXT")?;
    ensure_column(conn, "chat_messages", "action", "TEXT")?;
    ensure_column(conn, "assistant_prompt_runs", "nlp_engine", "TEXT DEFAULT 'regex'")?;

    conn.execute(
        "DELETE FROM manga_sources WHERE name IN ('ManhwaWeb', 'NovelCool ES')",
        [],
    )?;

    let default_manga_sources = [
        ("AniList Manga", "https://graphql.anilist.co", "multi", "metadata", "low", 1000i64),
        ("MangaDex API", "https://api.mangadex.org", "es/en", "api", "medium", 2000),
        ("ZonaTMO", "https://zonatmo.org", "es", "web", "high", 60),
        ("ShadeManga", "https://shademanga.com/api", "es", "api", "medium", 600),
    ];
    for (name, url, lang, src_type, risk, limit) in default_manga_sources {
        conn.execute(
            "INSERT OR IGNORE INTO manga_sources (name, base_url, language, type, enabled, risk_level, rate_limit)
             VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6)",
            params![name, url, lang, src_type, risk, limit],
        )?;
    }

    let indexes = [
        "CREATE INDEX IF NOT EXISTS idx_anime_title_nocase ON anime(title COLLATE NOCASE)",
        "CREATE INDEX IF NOT EXISTS idx_anime_title_romaji_nocase ON anime(title_romaji COLLATE NOCASE)",
        "CREATE INDEX IF NOT EXISTS idx_anime_title_english_nocase ON anime(title_english COLLATE NOCASE)",
        "CREATE INDEX IF NOT EXISTS idx_anime_status ON anime(status)",
        "CREATE INDEX IF NOT EXISTS idx_anime_type ON anime(type)",
        "CREATE INDEX IF NOT EXISTS idx_anime_year ON anime(year)",
        "CREATE INDEX IF NOT EXISTS idx_anime_season ON anime(season)",
        "CREATE INDEX IF NOT EXISTS idx_anime_year_season_popularity ON anime(year, season, popularity DESC, id DESC)",
        "CREATE INDEX IF NOT EXISTS idx_anime_adult_popularity ON anime(is_adult, popularity DESC, score DESC, id DESC)",
        "CREATE INDEX IF NOT EXISTS idx_anime_adult_year_season_pop ON anime(is_adult, year, season, popularity DESC, id DESC)",
        "CREATE INDEX IF NOT EXISTS idx_anime_score ON anime(score)",
        "CREATE INDEX IF NOT EXISTS idx_anime_popularity ON anime(popularity)",
        "CREATE INDEX IF NOT EXISTS idx_anime_status_popularity ON anime(status, popularity DESC, score DESC, id DESC)",
        "CREATE INDEX IF NOT EXISTS idx_anime_is_adult ON anime(is_adult)",
        "CREATE INDEX IF NOT EXISTS idx_anime_source_external ON anime(source, external_id)",
        "CREATE INDEX IF NOT EXISTS idx_anime_mal_id ON anime(mal_id)",
        "CREATE INDEX IF NOT EXISTS idx_anime_episode_sources_provider ON anime_episode_sources(provider_id, anime_id)",
        "CREATE INDEX IF NOT EXISTS idx_manga_title_nocase ON manga(title COLLATE NOCASE)",
        "CREATE INDEX IF NOT EXISTS idx_manga_title_romaji_nocase ON manga(title_romaji COLLATE NOCASE)",
        "CREATE INDEX IF NOT EXISTS idx_manga_source_external ON manga(source, external_id)",
        "CREATE INDEX IF NOT EXISTS idx_manga_mal_id ON manga(mal_id)",
        "CREATE INDEX IF NOT EXISTS idx_manga_status ON manga(status)",
        "CREATE INDEX IF NOT EXISTS idx_manga_format ON manga(format)",
        "CREATE INDEX IF NOT EXISTS idx_manga_year ON manga(year)",
        "CREATE INDEX IF NOT EXISTS idx_manga_popularity ON manga(popularity)",
        "CREATE INDEX IF NOT EXISTS idx_manga_user_list_status ON manga_user_list(read_status)",
        "CREATE INDEX IF NOT EXISTS idx_manga_chapters_manga ON manga_chapters(manga_id)",
        "CREATE INDEX IF NOT EXISTS idx_manga_source_links_manga ON manga_source_links(manga_id, is_primary DESC)",
        "CREATE INDEX IF NOT EXISTS idx_genres_name_nocase ON genres(name COLLATE NOCASE)",
        "CREATE INDEX IF NOT EXISTS idx_anime_genres_genre_anime ON anime_genres(genre_id, anime_id)",
        "CREATE INDEX IF NOT EXISTS idx_user_list_watch_status ON user_list(watch_status)",
        "CREATE INDEX IF NOT EXISTS idx_user_list_favorite ON user_list(favorite)",
        "CREATE INDEX IF NOT EXISTS idx_user_list_updated_at ON user_list(updated_at)",
        "CREATE INDEX IF NOT EXISTS idx_watched_episodes_anime ON watched_episodes(anime_id)",
    ];
    for idx in indexes {
        conn.execute(idx, [])?;
    }

    let default_sources = [
        ("AniList API", "https://graphql.anilist.co", "api", 1000i64),
        ("Jikan API (MyAnimeList)", "https://api.jikan.moe/v4", "api", 2000),
        ("Kitsu API", "https://kitsu.io/api/edge", "api", 1000),
        ("AnimeV1 Scraping", "https://animev1.com", "scraping", 3000),
    ];
    for (name, url, src_type, limit) in default_sources {
        conn.execute(
            "INSERT OR IGNORE INTO sources (name, base_url, type, enabled, rate_limit)
             VALUES (?1, ?2, ?3, 1, ?4)",
            params![name, url, src_type, limit],
        )?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn creates_all_20_tables_and_31_indexes_without_demo_data() {
        let dir = tempdir().unwrap();
        let db = Database::open(dir.path().join("database.sqlite")).unwrap();
        db.init_schema().await.unwrap();

        let (tables, indexes, anime_count, sources_count, manga_sources_count) = db
            .run(|conn| {
                let tables: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                    [],
                    |r| r.get(0),
                )?;
                let indexes: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name LIKE 'idx_%'",
                    [],
                    |r| r.get(0),
                )?;
                let anime_count: i64 = conn.query_row("SELECT COUNT(*) FROM anime", [], |r| r.get(0))?;
                let sources_count: i64 = conn.query_row("SELECT COUNT(*) FROM sources", [], |r| r.get(0))?;
                let manga_sources_count: i64 = conn.query_row("SELECT COUNT(*) FROM manga_sources", [], |r| r.get(0))?;
                Ok((tables, indexes, anime_count, sources_count, manga_sources_count))
            })
            .await
            .unwrap();

        assert_eq!(tables, 21);
        assert_eq!(indexes, 34);
        assert_eq!(anime_count, 0, "Normal installs must never insert demo data");
        assert_eq!(sources_count, 4);
        assert_eq!(manga_sources_count, 4);
    }

    #[tokio::test]
    async fn vacuum_backup_and_atomic_restore_work_with_rollback() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("database.sqlite");
        let db = Database::open(&db_path).unwrap();
        db.init_schema().await.unwrap();

        db.run(|conn| {
            conn.execute("INSERT INTO anime (title, year) VALUES (?1, ?2)", params!["Frieren", 2023])?;
            Ok(())
        })
        .await
        .unwrap();

        let backup_path = dir.path().join("backups/initial.sqlite");
        db.create_vacuum_backup(backup_path.clone()).await.unwrap();
        assert!(backup_path.exists());

        // Mutate live DB, then restore from staging copy of initial backup
        db.run(|conn| {
            conn.execute("INSERT INTO anime (title, year) VALUES (?1, ?2)", params!["Extra", 2024])?;
            Ok(())
        })
        .await
        .unwrap();

        let staging_path = dir.path().join("staging.sqlite");
        fs::copy(&backup_path, &staging_path).unwrap();
        db.replace_database_from_staging(staging_path, Some(dir.path().join("backups/emergency.sqlite")))
            .await
            .unwrap();

        let count: i64 = db
            .run(|conn| Ok(conn.query_row("SELECT COUNT(*) FROM anime", [], |r| r.get(0))?))
            .await
            .unwrap();
        assert_eq!(count, 1);

        // Corrupt staging must fail and preserve the live DB
        let corrupt = dir.path().join("corrupt.sqlite");
        fs::write(&corrupt, b"not a valid sqlite database").unwrap();
        let err = db.replace_database_from_staging(corrupt, None).await;
        assert!(err.is_err());

        let count_after: i64 = db
            .run(|conn| Ok(conn.query_row("SELECT COUNT(*) FROM anime", [], |r| r.get(0))?))
            .await
            .unwrap();
        assert_eq!(count_after, 1);

        // Path traversal outside db_dir must be rejected
        let outside_dir = tempdir().unwrap();
        let outside_file = outside_dir.path().join("evil.sqlite");
        fs::write(&outside_file, b"x").unwrap();
        assert!(db.replace_database_from_staging(outside_file, None).await.is_err());
    }
}

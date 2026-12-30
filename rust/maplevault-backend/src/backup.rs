use chrono::{DateTime, Utc};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::db::Database;

pub const MAX_BACKUPS: usize = 10;
pub const MAX_EMERGENCY_BACKUPS: usize = 3;
pub const BACKUP_FRESHNESS_MS: i64 = 24 * 60 * 60 * 1000;
pub const PERIODIC_BACKUP_INTERVAL_SECS: u64 = 24 * 60 * 60;

pub const REQUIRED_TABLES: &[&str] = &[
    "anime",
    "genres",
    "anime_genres",
    "user_list",
    "sources",
    "scraping_logs",
    "chat_messages",
    "bot_memory",
    "ai_settings",
    "assistant_prompt_runs",
    "assistant_memory",
    "watched_episodes",
    "anime_relations",
    "anime_translations",
    "manga",
    "manga_genres",
    "manga_user_list",
    "manga_chapters",
    "manga_sources",
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupEntry {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub created_at: String,
}

pub fn backup_dir(db_dir: &Path) -> PathBuf {
    db_dir.join("backups")
}

fn ensure_backup_dir(db_dir: &Path) -> Result<PathBuf, String> {
    let dir = backup_dir(db_dir);
    if !dir.exists() {
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    }
    Ok(dir)
}

fn generate_backup_name() -> String {
    let ts = Utc::now().format("%Y-%m-%d_%H-%M-%S-%3f");
    format!("maplevault_backup_{ts}.sqlite")
}

pub fn list_backups(db_dir: &Path) -> Vec<BackupEntry> {
    let Ok(dir) = ensure_backup_dir(db_dir) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };

    let mut items: Vec<(SystemTime, BackupEntry)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.ends_with(".sqlite") {
                return None;
            }
            let full_path = entry.path();
            let meta = fs::metadata(&full_path).ok()?;
            if !meta.is_file() {
                return None;
            }
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            let dt: DateTime<Utc> = modified.into();
            Some((
                modified,
                BackupEntry {
                    name,
                    path: full_path.to_string_lossy().to_string(),
                    size_bytes: meta.len(),
                    created_at: dt.to_rfc3339(),
                },
            ))
        })
        .collect();

    items.sort_by(|a, b| b.0.cmp(&a.0));
    items.into_iter().map(|(_, e)| e).collect()
}

pub fn validate_backup_file(path: &Path) -> Result<(), String> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("No se pudo abrir el respaldo: {e}"))?;

    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(|_| "El archivo no superó la verificación de integridad de SQLite.".to_string())?;
    if !integrity.eq_ignore_ascii_case("ok") {
        return Err("El archivo no superó la verificación de integridad de SQLite.".to_string());
    }

    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .map_err(|e| e.to_string())?;
    let available: HashSet<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();

    let missing: Vec<&str> = REQUIRED_TABLES
        .iter()
        .copied()
        .filter(|t| !available.contains(*t))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "El respaldo no es compatible con esta versión de MapleVault. Faltan tablas: {}.",
            missing.join(", ")
        ));
    }

    let mut fk_stmt = conn
        .prepare("PRAGMA foreign_key_check")
        .map_err(|e| e.to_string())?;
    let has_fk_error = fk_stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .next()
        .is_some();
    if has_fk_error {
        return Err("El respaldo contiene relaciones inválidas entre registros.".to_string());
    }

    Ok(())
}

pub async fn create_backup(db: &Database) -> Result<PathBuf, String> {
    let dir = ensure_backup_dir(&db.db_dir)?;
    if !db.db_path.exists() {
        return Err("La base de datos no existe todavía.".to_string());
    }
    let backup_path = dir.join(generate_backup_name());
    db.create_vacuum_backup(backup_path.clone())
        .await
        .map_err(|e| e.to_string())?;
    prune_old_backups(&dir);
    Ok(backup_path)
}

pub async fn restore_backup(db: &Database, raw_backup_path: &str) -> Result<(), String> {
    let dir = ensure_backup_dir(&db.db_dir)?;
    let requested = PathBuf::from(raw_backup_path);
    if !requested.exists() {
        return Err("El archivo de backup no existe.".to_string());
    }

    let canonical_dir = fs::canonicalize(&dir).map_err(|e| e.to_string())?;
    let canonical_backup = fs::canonicalize(&requested)
        .map_err(|_| "Ruta de backup no válida o fuera del directorio permitido.".to_string())?;

    if !canonical_backup.starts_with(&canonical_dir) {
        return Err("El archivo de backup apunta fuera del directorio permitido.".to_string());
    }

    let meta = fs::metadata(&canonical_backup).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() == 0 {
        return Err("El archivo de backup está vacío o no es un archivo válido.".to_string());
    }

    let check_path = canonical_backup.clone();
    tokio::task::spawn_blocking(move || validate_backup_file(&check_path))
        .await
        .map_err(|e| e.to_string())??;

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let db_name = db
        .db_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "database.sqlite".to_string());
    let staging_path = db
        .db_dir
        .join(format!("{db_name}.restore-{}-{ts}.tmp", std::process::id()));
    let emergency_path = dir.join(format!("emergency_before_restore_{ts}.sqlite"));

    fs::copy(&canonical_backup, &staging_path).map_err(|e| e.to_string())?;

    let staging_check = staging_path.clone();
    if let Err(err) = tokio::task::spawn_blocking(move || validate_backup_file(&staging_check))
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r)
    {
        let _ = fs::remove_file(&staging_path);
        return Err(err);
    }

    let emergency_opt = if db.db_path.exists() {
        Some(emergency_path)
    } else {
        None
    };
    let result = db
        .replace_database_from_staging(staging_path.clone(), emergency_opt)
        .await
        .map_err(|e| e.to_string());
    let _ = fs::remove_file(&staging_path);
    result?;

    prune_old_backups(&dir);
    Ok(())
}

pub fn delete_backup(db_dir: &Path, name: &str) -> Result<(), String> {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err("Nombre de copia de seguridad no válido.".to_string());
    }
    let dir = ensure_backup_dir(db_dir)?;
    let target = dir.join(name);
    if !target.exists() {
        return Err("Backup no encontrado.".to_string());
    }
    let canonical_dir = fs::canonicalize(&dir).map_err(|e| e.to_string())?;
    let canonical_target = fs::canonicalize(&target).map_err(|e| e.to_string())?;
    if !canonical_target.starts_with(&canonical_dir) {
        return Err("Ruta fuera del directorio de backups.".to_string());
    }
    fs::remove_file(canonical_target).map_err(|e| e.to_string())
}

fn prune_old_backups(dir: &Path) {
    prune_group(dir, "maplevault_backup_", MAX_BACKUPS);
    prune_group(dir, "emergency_before_restore_", MAX_EMERGENCY_BACKUPS);
}

fn prune_group(dir: &Path, prefix: &str, max_files: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if name.ends_with(".sqlite") && name.starts_with(prefix) {
                let path = e.path();
                let mtime = fs::metadata(&path).ok()?.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                Some((mtime, path))
            } else {
                None
            }
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in files.into_iter().skip(max_files) {
        let _ = fs::remove_file(path);
    }
}

pub fn has_recent_backup(backups: &[BackupEntry], now: DateTime<Utc>) -> bool {
    backups.iter().any(|backup| {
        DateTime::parse_from_rfc3339(&backup.created_at)
            .map(|dt| {
                let age_ms = (now - dt.with_timezone(&Utc)).num_milliseconds();
                (0..BACKUP_FRESHNESS_MS).contains(&age_ms)
            })
            .unwrap_or(false)
    })
}

pub async fn ensure_startup_backup(db: &Database) {
    if has_recent_backup(&list_backups(&db.db_dir), Utc::now()) {
        return;
    }
    match create_backup(db).await {
        Ok(path) => {
            eprintln!("[MapleVault] Backup automatico creado: {}", path.display());
        }
        Err(err) => {
            eprintln!("[MapleVault] No se pudo crear backup automatico: {err}");
        }
    }
}

pub fn spawn_periodic_backups(db: Database) {
    tokio::spawn(async move {
        let mut ticker =
            tokio::time::interval(std::time::Duration::from_secs(PERIODIC_BACKUP_INTERVAL_SECS));
        // Consume immediate first tick so periodic backup runs 24h after startup.
        ticker.tick().await;
        loop {
            ticker.tick().await;
            match create_backup(&db).await {
                Ok(path) => {
                    eprintln!("[MapleVault] Backup periodico creado: {}", path.display());
                }
                Err(err) => {
                    eprintln!("[MapleVault] Error en backup periodico: {err}");
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use tempfile::tempdir;

    #[tokio::test]
    async fn startup_backup_creates_once_and_skips_when_recent() {
        let dir = tempdir().unwrap();
        let db = Database::open(dir.path().join("database.sqlite")).unwrap();
        db.init_schema().await.unwrap();

        ensure_startup_backup(&db).await;
        let first = list_backups(&db.db_dir);
        assert_eq!(first.len(), 1);
        assert!(has_recent_backup(&first, Utc::now()));

        ensure_startup_backup(&db).await;
        let second = list_backups(&db.db_dir);
        assert_eq!(second.len(), 1);
        assert_eq!(first[0].name, second[0].name);
    }

    #[tokio::test]
    async fn create_list_restore_and_delete_backup_cycle() {
        let dir = tempdir().unwrap();
        let db = Database::open(dir.path().join("database.sqlite")).unwrap();
        db.init_schema().await.unwrap();

        db.run(|conn| {
            conn.execute("INSERT INTO anime (title, year) VALUES (?1, ?2)", params!["Monster", 2004])?;
            Ok(())
        })
        .await
        .unwrap();

        let created = create_backup(&db).await.unwrap();
        assert!(created.exists());
        let list = list_backups(&db.db_dir);
        assert_eq!(list.len(), 1);

        // Mutate live DB, restore, verify rollback
        db.run(|conn| {
            conn.execute("INSERT INTO anime (title, year) VALUES (?1, ?2)", params!["Temp", 2025])?;
            Ok(())
        })
        .await
        .unwrap();

        restore_backup(&db, &created.to_string_lossy()).await.unwrap();
        let count: i64 = db
            .run(|conn| Ok(conn.query_row("SELECT COUNT(*) FROM anime", [], |r| r.get(0))?))
            .await
            .unwrap();
        assert_eq!(count, 1);

        // Reject traversal on delete and outside path on restore
        assert!(delete_backup(&db.db_dir, "../database.sqlite").is_err());
        let outside = tempdir().unwrap();
        let outside_file = outside.path().join("evil.sqlite");
        fs::write(&outside_file, b"invalid").unwrap();
        assert!(restore_backup(&db, &outside_file.to_string_lossy()).await.is_err());

        // Delete created backup
        let name = created.file_name().unwrap().to_string_lossy().to_string();
        delete_backup(&db.db_dir, &name).unwrap();
        assert!(!created.exists());
    }

    #[test]
    fn rejects_backup_missing_required_tables() {
        let dir = tempdir().unwrap();
        let bad_db = dir.path().join("incomplete.sqlite");
        let conn = Connection::open(&bad_db).unwrap();
        conn.execute("CREATE TABLE anime (id INTEGER PRIMARY KEY)", []).unwrap();
        drop(conn);
        let err = validate_backup_file(&bad_db).unwrap_err();
        assert!(err.contains("Faltan tablas"));
    }
}

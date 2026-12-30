use chrono::Utc;
use reqwest::Client;
use serde::Serialize;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::db::Database;
use crate::routes::common::save_normalized_anime_to_local;
use crate::scraping::anilist::sync_season_from_anilist;
use crate::scraping::{log_scraping, new_uuid_v4};

pub const SCRAPING_SEASONS: &[&str] = &["winter", "spring", "summer", "fall"];
pub const MASSIVE_SYNC_MIN_DELAY_MS: u64 = 1500;
pub const MASSIVE_SYNC_MAX_SEASON_RETRIES: u32 = 2;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrapingJobStatus {
    pub job_id: Option<String>,
    pub job_type: Option<String>,
    pub state: String,
    pub start_year: Option<i64>,
    pub end_year: Option<i64>,
    pub current_year: Option<i64>,
    pub current_season: Option<String>,
    pub completed_seasons: usize,
    pub total_seasons: usize,
    pub successful_seasons: usize,
    pub failed_seasons: usize,
    pub total_imported: usize,
    pub retry_count: usize,
    pub request_delay_ms: u64,
    pub progress_percent: u32,
    pub message: String,
    pub last_error: Option<String>,
    pub started_at: Option<String>,
    pub updated_at: Option<String>,
    pub completed_at: Option<String>,
}

impl Default for ScrapingJobStatus {
    fn default() -> Self {
        Self {
            job_id: None,
            job_type: None,
            state: "idle".to_string(),
            start_year: None,
            end_year: None,
            current_year: None,
            current_season: None,
            completed_seasons: 0,
            total_seasons: 0,
            successful_seasons: 0,
            failed_seasons: 0,
            total_imported: 0,
            retry_count: 0,
            request_delay_ms: 0,
            progress_percent: 0,
            message: "No hay una sincronización en curso.".to_string(),
            last_error: None,
            started_at: None,
            updated_at: None,
            completed_at: None,
        }
    }
}

#[derive(Clone, Default)]
pub struct ScrapingJobTracker {
    inner: Arc<Mutex<ScrapingJobStatus>>,
}

impl ScrapingJobTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_running(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).state == "running"
    }

    pub fn get_status(&self) -> ScrapingJobStatus {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn start_season(&self, year: i64, season: &str, delay_ms: u64) -> Result<ScrapingJobStatus, &'static str> {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == "running" {
            return Err("Ya hay una sincronización en curso.");
        }
        let now = Utc::now().to_rfc3339();
        *st = ScrapingJobStatus {
            job_id: Some(new_uuid_v4()),
            job_type: Some("season".to_string()),
            state: "running".to_string(),
            start_year: Some(year),
            end_year: Some(year),
            current_year: Some(year),
            current_season: Some(season.to_string()),
            total_seasons: 1,
            request_delay_ms: delay_ms,
            message: format!("Sincronizando {year} {season}..."),
            started_at: Some(now.clone()),
            updated_at: Some(now),
            ..Default::default()
        };
        Ok(st.clone())
    }

    pub fn start_massive(&self, start_year: i64, end_year: i64, delay_ms: u64) -> Result<ScrapingJobStatus, &'static str> {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == "running" {
            return Err("Ya hay una sincronización en curso.");
        }
        let now = Utc::now().to_rfc3339();
        let total = (end_year - start_year + 1).max(0) as usize * SCRAPING_SEASONS.len();
        *st = ScrapingJobStatus {
            job_id: Some(new_uuid_v4()),
            job_type: Some("massive".to_string()),
            state: "running".to_string(),
            start_year: Some(start_year),
            end_year: Some(end_year),
            total_seasons: total,
            request_delay_ms: delay_ms,
            message: format!("Preparando sincronización desde {start_year} hasta {end_year}."),
            started_at: Some(now.clone()),
            updated_at: Some(now),
            ..Default::default()
        };
        Ok(st.clone())
    }

    pub fn season_started(&self, year: i64, season: &str) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.state != "running" {
            return;
        }
        st.current_year = Some(year);
        st.current_season = Some(season.to_string());
        st.updated_at = Some(Utc::now().to_rfc3339());
        st.message = format!("Sincronizando {year} {season}...");
    }

    pub fn season_retrying(&self, year: i64, season: &str, delay_ms: u64, message: &str) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.state != "running" {
            return;
        }
        st.retry_count += 1;
        st.current_year = Some(year);
        st.current_season = Some(season.to_string());
        st.last_error = Some(message.to_string());
        st.updated_at = Some(Utc::now().to_rfc3339());
        st.message = format!(
            "Esperando {} s antes de reintentar {year} {season}.",
            delay_ms.div_ceil(1000)
        );
    }

    pub fn season_completed(&self, year: i64, season: &str, imported: usize) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.state != "running" {
            return;
        }
        st.completed_seasons += 1;
        st.successful_seasons += 1;
        st.total_imported += imported;
        st.last_error = None;
        st.updated_at = Some(Utc::now().to_rfc3339());
        st.message = format!("{year} {season} completado: {imported} series procesadas.");
        st.progress_percent = compute_progress(st.completed_seasons, st.total_seasons);
    }

    pub fn season_failed(&self, year: i64, season: &str, message: &str) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.state != "running" {
            return;
        }
        st.completed_seasons += 1;
        st.failed_seasons += 1;
        st.last_error = Some(message.to_string());
        st.updated_at = Some(Utc::now().to_rfc3339());
        st.message = format!("{year} {season} no pudo completarse.");
        st.progress_percent = compute_progress(st.completed_seasons, st.total_seasons);
    }

    pub fn complete(&self, total_imported: Option<usize>) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.state != "running" {
            return;
        }
        if let Some(total) = total_imported {
            st.total_imported = total;
        }
        let now = Utc::now().to_rfc3339();
        st.state = if st.failed_seasons > 0 {
            "completed_with_errors".to_string()
        } else {
            "completed".to_string()
        };
        st.progress_percent = 100;
        st.completed_at = Some(now.clone());
        st.updated_at = Some(now);
        st.message = if st.failed_seasons > 0 {
            format!(
                "Sincronización terminada con {} temporadas pendientes de reintento.",
                st.failed_seasons
            )
        } else {
            format!("Sincronización completada: {} series procesadas.", st.total_imported)
        };
    }

    pub fn fail(&self, message: &str) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = Utc::now().to_rfc3339();
        st.state = "failed".to_string();
        st.last_error = Some(message.to_string());
        st.message = format!("La sincronización se interrumpió: {message}");
        st.completed_at = Some(now.clone());
        st.updated_at = Some(now);
        st.progress_percent = compute_progress(st.completed_seasons, st.total_seasons);
    }
}

fn compute_progress(done: usize, total: usize) -> u32 {
    if total == 0 {
        0
    } else {
        ((done as f64 / total as f64) * 100.0).round().min(100.0) as u32
    }
}

pub async fn persist_anime_batch(db: &Database, items: Vec<Value>) -> Result<usize, String> {
    let mut saved = 0usize;
    for item in items {
        db.with_transaction(move |conn| save_normalized_anime_to_local(conn, &item, "AniList"))
            .await
            .map_err(|e| e.to_string())?;
        saved += 1;
    }
    Ok(saved)
}

#[allow(clippy::too_many_arguments)]
pub async fn run_massive_year_sync(
    db: Database,
    no_redirect_client: Client,
    tracker: ScrapingJobTracker,
    invalidate_caches: impl Fn() + Send + Sync + 'static,
    start_year: i64,
    end_year: i64,
    request_delay_ms: u64,
) {
    let safe_delay = request_delay_ms.clamp(MASSIVE_SYNC_MIN_DELAY_MS, 60_000);
    log_scraping(
        &db,
        "Massive Scraping",
        &format!("Sincronización masiva desde {start_year}"),
        "started",
        &format!("Iniciando importación desde el año {start_year} hasta {end_year}"),
    )
    .await;

    let mut total_imported = 0usize;
    let total_seasons = (end_year - start_year + 1).max(0) as usize * SCRAPING_SEASONS.len();
    let mut processed = 0usize;
    let mut failed = 0usize;

    for year in start_year..=end_year {
        for &season in SCRAPING_SEASONS {
            tracker.season_started(year, season);
            let mut succeeded = false;
            let mut last_err = String::new();

            for attempt in 0..=MASSIVE_SYNC_MAX_SEASON_RETRIES {
                match sync_season_from_anilist(&db, &no_redirect_client, year, season, safe_delay, 3).await {
                    Ok(items) => match persist_anime_batch(&db, items).await {
                        Ok(count) => {
                            if count > 0 {
                                invalidate_caches();
                            }
                            total_imported += count;
                            processed += 1;
                            tracker.season_completed(year, season, count);
                            log_scraping(
                                &db,
                                "Massive Scraping",
                                &format!("Sincronización masiva: {year} {season}"),
                                "success",
                                &format!("Sincronizados {count} animes. Progreso: {processed}/{total_seasons} temporadas."),
                            )
                            .await;
                            succeeded = true;
                            break;
                        }
                        Err(e) => {
                            last_err = e;
                            break;
                        }
                    },
                    Err(e) => {
                        last_err = e.clone();
                        if attempt < MASSIVE_SYNC_MAX_SEASON_RETRIES {
                            let delay = (safe_delay * 4).max(6000).saturating_mul(1 << attempt).min(60_000);
                            tracker.season_retrying(year, season, delay, &e);
                            tokio::time::sleep(Duration::from_millis(delay)).await;
                        }
                    }
                }
            }

            if !succeeded {
                processed += 1;
                failed += 1;
                tracker.season_failed(year, season, &last_err);
                log_scraping(
                    &db,
                    "Massive Scraping",
                    &format!("Sincronización masiva: {year} {season}"),
                    "error",
                    &format!("Fallo definitivo: {last_err}. Progreso: {processed}/{total_seasons} temporadas."),
                )
                .await;
            }

            if processed < total_seasons {
                tokio::time::sleep(Duration::from_millis(safe_delay)).await;
            }
        }
    }

    invalidate_caches();
    log_scraping(
        &db,
        "Massive Scraping",
        "Sincronización masiva terminada",
        if failed > 0 { "error" } else { "success" },
        &if failed > 0 {
            format!("Sincronización terminada con {failed} temporadas pendientes. Total de animes importados/actualizados: {total_imported}")
        } else {
            format!("Sincronización masiva completada. Total de animes importados/actualizados: {total_imported}")
        },
    )
    .await;
    tracker.complete(Some(total_imported));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_transitions_idle_running_completed() {
        let tracker = ScrapingJobTracker::new();
        assert!(!tracker.is_running());
        assert_eq!(tracker.get_status().state, "idle");

        tracker.start_season(2025, "winter", 1500).unwrap();
        assert!(tracker.is_running());
        assert!(tracker.start_season(2025, "spring", 1500).is_err());

        tracker.season_completed(2025, "winter", 42);
        tracker.complete(Some(42));
        let st = tracker.get_status();
        assert_eq!(st.state, "completed");
        assert_eq!(st.progress_percent, 100);
        assert_eq!(st.total_imported, 42);
    }
}

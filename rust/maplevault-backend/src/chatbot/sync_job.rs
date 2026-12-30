use chrono::Utc;
use serde::Serialize;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncJobSnapshot {
    pub id: Option<String>,
    pub status: String,
    pub total: usize,
    pub processed: usize,
    pub updated: usize,
    pub errors: usize,
    pub current_title: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub error_message: Option<String>,
}

impl Default for SyncJobSnapshot {
    fn default() -> Self {
        Self {
            id: None,
            status: "idle".to_string(),
            total: 0,
            processed: 0,
            updated: 0,
            errors: 0,
            current_title: None,
            started_at: None,
            finished_at: None,
            error_message: None,
        }
    }
}

struct SyncJobInner {
    snapshot: SyncJobSnapshot,
    cancel_requested: bool,
    sequence: u64,
}

#[derive(Clone)]
pub struct SyncJobManager {
    inner: Arc<Mutex<SyncJobInner>>,
}

impl Default for SyncJobManager {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(SyncJobInner {
                snapshot: SyncJobSnapshot::default(),
                cancel_requested: false,
                sequence: 0,
            })),
        }
    }
}

impl SyncJobManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get_snapshot(&self) -> SyncJobSnapshot {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot
            .clone()
    }

    pub fn start(&self, total: usize) -> Result<SyncJobSnapshot, SyncJobSnapshot> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.snapshot.status == "running" || inner.snapshot.status == "cancelling" {
            return Err(inner.snapshot.clone());
        }
        inner.sequence += 1;
        let now = Utc::now();
        let job_id = format!("sync-{}-{}", now.timestamp_millis(), inner.sequence);
        inner.cancel_requested = false;
        inner.snapshot = SyncJobSnapshot {
            id: Some(job_id),
            status: "running".to_string(),
            total,
            processed: 0,
            updated: 0,
            errors: 0,
            current_title: None,
            started_at: Some(now.to_rfc3339()),
            finished_at: None,
            error_message: None,
        };
        Ok(inner.snapshot.clone())
    }

    pub fn is_cancellation_requested(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel_requested
    }

    pub fn begin_item(&self, job_id: &str, title: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.snapshot.id.as_deref() != Some(job_id) {
            return;
        }
        inner.snapshot.current_title = Some(title.to_string());
    }

    pub fn record_item(&self, job_id: &str, title: &str, outcome: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.snapshot.id.as_deref() != Some(job_id) {
            return;
        }
        inner.snapshot.current_title = Some(title.to_string());
        inner.snapshot.processed += 1;
        match outcome {
            "updated" => inner.snapshot.updated += 1,
            "error" => inner.snapshot.errors += 1,
            _ => {}
        }
    }

    pub fn finish(&self, job_id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.snapshot.id.as_deref() != Some(job_id) {
            return;
        }
        inner.snapshot.status = if inner.cancel_requested {
            "cancelled".to_string()
        } else {
            "completed".to_string()
        };
        inner.snapshot.current_title = None;
        inner.snapshot.finished_at = Some(Utc::now().to_rfc3339());
    }

    pub fn fail(&self, job_id: &str, err: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.snapshot.id.as_deref() != Some(job_id) {
            return;
        }
        inner.snapshot.status = "failed".to_string();
        inner.snapshot.current_title = None;
        inner.snapshot.finished_at = Some(Utc::now().to_rfc3339());
        inner.snapshot.error_message = Some(err.to_string());
    }

    pub fn request_cancellation(&self) -> (bool, SyncJobSnapshot) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.snapshot.status != "running" && inner.snapshot.status != "cancelling" {
            return (false, inner.snapshot.clone());
        }
        inner.cancel_requested = true;
        inner.snapshot.status = "cancelling".to_string();
        (true, inner.snapshot.clone())
    }
}

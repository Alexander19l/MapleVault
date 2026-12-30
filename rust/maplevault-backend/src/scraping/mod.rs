pub mod anilist;
pub mod identity;
pub mod jobs;
pub mod normalization;
pub mod providers;

use rand::RngCore;
use regex::Regex;
use rusqlite::params;

use crate::db::Database;

pub fn simplify_title(title: &str) -> String {
    if title.is_empty() {
        return String::new();
    }
    let non_alnum = Regex::new(r"[^a-z0-9\s]").unwrap();
    let tokens =
        Regex::new(r"(?i)\b(season|part|tv|ova|ona|movie|special|capitulo|capitulos)\s*\d*\b")
            .unwrap();
    let spaces = Regex::new(r"\s+").unwrap();
    let lower = title.to_lowercase();
    let step1 = non_alnum.replace_all(&lower, " ");
    let step2 = tokens.replace_all(&step1, "");
    spaces.replace_all(&step2, " ").trim().to_string()
}

pub async fn log_scraping(db: &Database, source: &str, action: &str, status: &str, message: &str) {
    let s = source.to_string();
    let a = action.to_string();
    let st = status.to_string();
    let m = message.to_string();
    let _ = db
        .run(move |conn| {
            conn.execute(
                "INSERT INTO scraping_logs (source, action, status, message) VALUES (?1, ?2, ?3, ?4)",
                params![s, a, st, m],
            )?;
            Ok(())
        })
        .await;
}

pub fn new_uuid_v4() -> String {
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

use reqwest::Client;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;

use crate::db::Database;
use crate::scraping::log_scraping;
use crate::scraping::normalization::{normalize_anilist_media, normalize_jikan_item};

const ANILIST_URL: &str = "https://graphql.anilist.co";
const JIKAN_URL: &str = "https://api.jikan.moe/v4/anime";
const UA: &str = "MapleVault-Local-Client";

const ANILIST_MEDIA_FIELDS: &str = "
  id idMal
  title { romaji english native }
  description seasonYear season status format episodes duration
  averageScore popularity
  coverImage { large }
  bannerImage
  studios(isMain: true) { nodes { name } }
  source genres isAdult siteUrl
  startDate { year month day }
  endDate { year month day }
  relations {
    edges {
      relationType
      node {
        id
        title { romaji english native }
        format type status
        coverImage { large }
      }
    }
  }";

fn parse_retry_after_ms(res: &reqwest::Response) -> u64 {
    res.headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|&n| n > 0.0)
        .map(|s| ((s * 1000.0).ceil() as u64).min(120_000))
        .unwrap_or(0)
}

pub async fn search_anilist(
    db: &Database,
    client: &Client,
    search_query: &str,
    page: u32,
    per_page: u32,
) -> Vec<Value> {
    let safe_page = page.max(1);
    let safe_per_page = per_page.clamp(1, 50);
    let gql = format!(
        "query ($search: String, $page: Int, $perPage: Int) {{
           Page(page: $page, perPage: $perPage) {{
             pageInfo {{ total currentPage lastPage hasNextPage perPage }}
             media(search: $search, type: ANIME) {{ {ANILIST_MEDIA_FIELDS} }}
           }}
         }}"
    );

    log_scraping(
        db,
        "AniList API",
        &format!("Buscar: \"{search_query}\" página {safe_page}"),
        "started",
        "Iniciando búsqueda externa",
    )
    .await;

    let res = client
        .post(ANILIST_URL)
        .timeout(Duration::from_secs(8))
        .header("Accept", "application/json")
        .header("User-Agent", UA)
        .json(&json!({
            "query": gql,
            "variables": { "search": search_query, "page": safe_page, "perPage": safe_per_page }
        }))
        .send()
        .await;

    match res {
        Ok(r) if r.status().is_success() => {
            let body: Value = r.json().await.unwrap_or(Value::Null);
            let items: Vec<Value> = body
                .pointer("/data/Page/media")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().map(normalize_anilist_media).collect())
                .unwrap_or_default();
            log_scraping(
                db,
                "AniList API",
                &format!("Buscar: \"{search_query}\" página {safe_page}"),
                "success",
                &format!("Encontrados {} resultados", items.len()),
            )
            .await;
            items
        }
        Ok(r) => {
            log_scraping(
                db,
                "AniList API",
                &format!("Buscar: \"{search_query}\" página {safe_page}"),
                "error",
                &format!("HTTP {}", r.status().as_u16()),
            )
            .await;
            Vec::new()
        }
        Err(err) => {
            log_scraping(
                db,
                "AniList API",
                &format!("Buscar: \"{search_query}\" página {safe_page}"),
                "error",
                &format!("Fallo: {err}"),
            )
            .await;
            Vec::new()
        }
    }
}

pub async fn get_anilist_anime_by_id(client: &Client, external_id: i64) -> Option<Value> {
    let gql = format!(
        "query ($id: Int) {{ Media(id: $id, type: ANIME) {{ {ANILIST_MEDIA_FIELDS} }} }}"
    );
    let res = client
        .post(ANILIST_URL)
        .timeout(Duration::from_secs(8))
        .header("Accept", "application/json")
        .header("User-Agent", UA)
        .json(&json!({ "query": gql, "variables": { "id": external_id } }))
        .send()
        .await
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    let body: Value = res.json().await.ok()?;
    let media = body.pointer("/data/Media")?;
    if media.is_null() {
        return None;
    }
    Some(normalize_anilist_media(media))
}

pub async fn sync_season_from_anilist(
    db: &Database,
    no_redirect_client: &Client,
    year: i64,
    season: &str,
    request_delay_ms: u64,
    max_retries: u32,
) -> Result<Vec<Value>, String> {
    let season_upper = season.to_uppercase();
    let gql = format!(
        "query ($year: Int, $season: MediaSeason, $page: Int) {{
           Page(page: $page, perPage: 50) {{
             pageInfo {{ hasNextPage }}
             media(seasonYear: $year, season: $season, type: ANIME) {{ {ANILIST_MEDIA_FIELDS} }}
           }}
         }}"
    );

    log_scraping(
        db,
        "AniList API",
        &format!("Sincronizar temporada: {year} {season}"),
        "started",
        &format!("Iniciando sincronización para {year}-{season}"),
    )
    .await;

    let mut media_by_id: HashMap<i64, Value> = HashMap::new();
    let mut page = 1u32;
    let mut has_next = true;

    while has_next && page <= 10 {
        let mut page_body: Option<Value> = None;
        let mut last_err = String::new();

        for attempt in 0..=max_retries {
            let res = no_redirect_client
                .post(ANILIST_URL)
                .timeout(Duration::from_secs(8))
                .header("Accept", "application/json")
                .header("User-Agent", UA)
                .json(&json!({
                    "query": gql,
                    "variables": { "year": year, "season": season_upper, "page": page }
                }))
                .send()
                .await;

            match res {
                Ok(r) => {
                    let status = r.status().as_u16();
                    let retry_after = parse_retry_after_ms(&r);
                    let body: Value = r.json().await.unwrap_or(Value::Null);
                    let gql_err = body.pointer("/errors/0");

                    if status == 429 || status >= 500 || gql_err.is_some() {
                        let msg = gql_err
                            .and_then(|e| e.get("message"))
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("AniList HTTP {status}"));
                        let gql_status = gql_err
                            .and_then(|e| e.get("status").or_else(|| e.pointer("/extensions/status")))
                            .and_then(Value::as_u64)
                            .unwrap_or(status as u64);
                        let retryable = gql_status == 429
                            || gql_status >= 500
                            || msg.to_lowercase().contains("too many request")
                            || msg.to_lowercase().contains("rate limit");
                        last_err = msg;
                        if !retryable || attempt >= max_retries {
                            break;
                        }
                        let backoff = (request_delay_ms * 3)
                            .max(5000)
                            .saturating_mul(1 << attempt)
                            .min(60_000)
                            .max(retry_after);
                        tokio::time::sleep(Duration::from_millis(backoff)).await;
                        continue;
                    }
                    page_body = Some(body);
                    break;
                }
                Err(err) => {
                    last_err = err.to_string();
                    if attempt >= max_retries {
                        break;
                    }
                    let backoff = (request_delay_ms * 3)
                        .max(5000)
                        .saturating_mul(1 << attempt)
                        .min(60_000);
                    tokio::time::sleep(Duration::from_millis(backoff)).await;
                }
            }
        }

        let Some(body) = page_body else {
            log_scraping(
                db,
                "AniList API",
                &format!("Sincronizar temporada: {year} {season}"),
                "error",
                &format!("Fallo: {last_err}"),
            )
            .await;
            return Err(last_err);
        };

        let Some(page_data) = body.pointer("/data/Page") else {
            let msg = format!("AniList no devolvió la página {page} de {year}-{season}.");
            log_scraping(db, "AniList API", &format!("Sincronizar temporada: {year} {season}"), "error", &msg).await;
            return Err(msg);
        };

        if let Some(arr) = page_data.get("media").and_then(Value::as_array) {
            for m in arr {
                if let Some(id) = m.get("id").and_then(Value::as_i64) {
                    media_by_id.insert(id, m.clone());
                }
            }
        }

        has_next = page_data
            .pointer("/pageInfo/hasNextPage")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        page += 1;
        if has_next && request_delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(request_delay_ms)).await;
        }
    }

    let results: Vec<Value> = media_by_id.values().map(normalize_anilist_media).collect();
    log_scraping(
        db,
        "AniList API",
        &format!("Sincronizar temporada: {year} {season}"),
        "success",
        &format!("Sincronizados {} animes de la temporada", results.len()),
    )
    .await;
    Ok(results)
}

pub async fn search_jikan(db: &Database, client: &Client, search_query: &str, page: u32, per_page: u32) -> Vec<Value> {
    let safe_page = page.max(1);
    let safe_per_page = per_page.clamp(1, 25);
    let res = client
        .get(JIKAN_URL)
        .timeout(Duration::from_secs(10))
        .header("User-Agent", UA)
        .query(&[
            ("q", search_query.to_string()),
            ("page", safe_page.to_string()),
            ("limit", safe_per_page.to_string()),
        ])
        .send()
        .await;

    match res {
        Ok(r) if r.status().is_success() => {
            let body: Value = r.json().await.unwrap_or(Value::Null);
            let items: Vec<Value> = body
                .get("data")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().map(normalize_jikan_item).collect())
                .unwrap_or_default();
            log_scraping(
                db,
                "Jikan API",
                &format!("Buscar: \"{search_query}\" página {safe_page}"),
                "success",
                &format!("Encontrados {} resultados", items.len()),
            )
            .await;
            items
        }
        _ => Vec::new(),
    }
}

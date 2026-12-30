use regex::Regex;
use serde_json::{json, Value};

pub fn normalize_anime_status(status: Option<&str>) -> &'static str {
    let norm = status.unwrap_or("").to_lowercase();
    if norm.contains("finish") || norm == "completed" || norm == "finished" {
        "finished"
    } else if norm.contains("air") || norm == "releasing" || norm == "currently airing" {
        "airing"
    } else if norm.contains("yet") || norm == "not_yet_released" || norm == "upcoming" {
        "upcoming"
    } else if norm.contains("cancel") {
        "cancelled"
    } else {
        "unknown"
    }
}

pub fn normalize_anime_type(anime_type: Option<&str>) -> &'static str {
    match anime_type.unwrap_or("").to_lowercase().as_str() {
        "tv" | "tv_special" => "tv",
        "movie" => "movie",
        "ova" => "ova",
        "ona" => "ona",
        "special" => "special",
        _ => "tv",
    }
}

pub fn normalize_anilist_relations(edges: &[Value]) -> Vec<Value> {
    edges
        .iter()
        .filter_map(|edge| {
            let rel_type = edge.get("relationType")?.as_str()?.to_uppercase();
            if rel_type != "PREQUEL" && rel_type != "SEQUEL" {
                return None;
            }
            let node = edge.get("node")?;
            let media_type = node.get("type")?.as_str()?.to_uppercase();
            if media_type != "ANIME" {
                return None;
            }
            let title_obj = node.get("title");
            let title = title_obj
                .and_then(|t| t.get("english").and_then(Value::as_str))
                .or_else(|| title_obj.and_then(|t| t.get("romaji").and_then(Value::as_str)))
                .or_else(|| title_obj.and_then(|t| t.get("native").and_then(Value::as_str)))
                .unwrap_or("Título no disponible");
            Some(json!({
                "related_external_id": node.get("id").cloned().unwrap_or(Value::Null),
                "relation_type": rel_type,
                "title": title,
                "format": node.get("format").cloned().unwrap_or(Value::Null),
                "type": node.get("type").cloned().unwrap_or(Value::Null),
                "status": node.get("status").and_then(Value::as_str).map(|s| normalize_anime_status(Some(s))),
                "cover_image": node.get("coverImage").and_then(|c| c.get("large")).cloned().unwrap_or(Value::Null)
            }))
        })
        .collect()
}

fn format_anilist_date(obj: Option<&Value>) -> Option<String> {
    let year = obj?.get("year")?.as_i64()?;
    let month = obj?.get("month").and_then(Value::as_i64).unwrap_or(1);
    let day = obj?.get("day").and_then(Value::as_i64).unwrap_or(1);
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

pub fn normalize_anilist_media(media: &Value) -> Value {
    let tag_re = Regex::new(r"</?[^>]+(>|$)").unwrap();
    let title_obj = media.get("title");
    let title = title_obj
        .and_then(|t| t.get("english").and_then(Value::as_str))
        .or_else(|| title_obj.and_then(|t| t.get("romaji").and_then(Value::as_str)))
        .or_else(|| title_obj.and_then(|t| t.get("native").and_then(Value::as_str)))
        .unwrap_or("Título no disponible");
    let synopsis = media
        .get("description")
        .and_then(Value::as_str)
        .map(|d| tag_re.replace_all(d, "").to_string())
        .unwrap_or_default();
    let score = media
        .get("averageScore")
        .and_then(Value::as_f64)
        .filter(|&s| s > 0.0)
        .map(|s| s / 10.0);
    let relations = media
        .get("relations")
        .and_then(|r| r.get("edges"))
        .and_then(Value::as_array)
        .map(|edges| normalize_anilist_relations(edges))
        .unwrap_or_default();

    json!({
        "external_id": media.get("id").cloned().unwrap_or(Value::Null),
        "mal_id": media.get("idMal").cloned().unwrap_or(Value::Null),
        "source": "AniList",
        "title": title,
        "title_romaji": title_obj.and_then(|t| t.get("romaji")).cloned().unwrap_or(Value::Null),
        "title_english": title_obj.and_then(|t| t.get("english")).cloned().unwrap_or(Value::Null),
        "title_japanese": title_obj.and_then(|t| t.get("native")).cloned().unwrap_or(Value::Null),
        "synopsis": synopsis,
        "year": media.get("seasonYear").cloned().unwrap_or(Value::Null),
        "season": media.get("season").and_then(Value::as_str).map(|s| s.to_lowercase()),
        "status": normalize_anime_status(media.get("status").and_then(Value::as_str)),
        "type": normalize_anime_type(media.get("format").and_then(Value::as_str)),
        "episodes": media.get("episodes").cloned().unwrap_or(Value::Null),
        "duration": media.get("duration").cloned().unwrap_or(Value::Null),
        "score": score,
        "popularity": media.get("popularity").cloned().unwrap_or(Value::Null),
        "cover_image": media.get("coverImage").and_then(|c| c.get("large")).cloned().unwrap_or(Value::Null),
        "banner_image": media.get("bannerImage").cloned().unwrap_or(Value::Null),
        "studio": media.get("studios").and_then(|s| s.get("nodes")).and_then(Value::as_array).and_then(|a| a.first()).and_then(|n| n.get("name")).cloned().unwrap_or(Value::Null),
        "source_material": media.get("source").and_then(Value::as_str).map(|s| s.to_lowercase()),
        "start_date": format_anilist_date(media.get("startDate")),
        "end_date": format_anilist_date(media.get("endDate")),
        "genres": media.get("genres").cloned().unwrap_or_else(|| json!([])),
        "official_url": media.get("siteUrl").cloned().unwrap_or(Value::Null),
        "is_adult": if media.get("isAdult").and_then(Value::as_bool) == Some(true) { 1 } else { 0 },
        "relations": relations
    })
}

pub fn normalize_jikan_item(m: &Value) -> Value {
    let start = m
        .get("aired")
        .and_then(|a| a.get("from"))
        .and_then(Value::as_str)
        .and_then(|s| s.split('T').next())
        .map(str::to_string);
    let end = m
        .get("aired")
        .and_then(|a| a.get("to"))
        .and_then(Value::as_str)
        .and_then(|s| s.split('T').next())
        .map(str::to_string);
    let year = m.get("year").and_then(Value::as_i64).or_else(|| {
        m.get("aired")
            .and_then(|a| a.get("prop"))
            .and_then(|p| p.get("from"))
            .and_then(|f| f.get("year"))
            .and_then(Value::as_i64)
    });
    let duration = m
        .get("duration")
        .and_then(Value::as_str)
        .and_then(|d| d.split_whitespace().next())
        .and_then(|n| n.parse::<i64>().ok());
    let genres: Vec<Value> = m
        .get("genres")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|g| g.get("name").and_then(Value::as_str))
                .map(|s| Value::String(s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let title = m
        .get("title_english")
        .and_then(Value::as_str)
        .or_else(|| m.get("title").and_then(Value::as_str))
        .unwrap_or("Título no disponible");

    json!({
        "external_id": m.get("mal_id").cloned().unwrap_or(Value::Null),
        "mal_id": m.get("mal_id").cloned().unwrap_or(Value::Null),
        "source": "MyAnimeList",
        "title": title,
        "title_romaji": m.get("title").cloned().unwrap_or(Value::Null),
        "title_english": m.get("title_english").cloned().unwrap_or(Value::Null),
        "title_japanese": m.get("title_japanese").cloned().unwrap_or(Value::Null),
        "synopsis": m.get("synopsis").cloned().unwrap_or_else(|| json!("")),
        "year": year,
        "season": m.get("season").and_then(Value::as_str).map(|s| s.to_lowercase()),
        "status": normalize_anime_status(m.get("status").and_then(Value::as_str)),
        "type": normalize_anime_type(m.get("type").and_then(Value::as_str)),
        "episodes": m.get("episodes").cloned().unwrap_or(Value::Null),
        "duration": duration,
        "score": m.get("score").cloned().unwrap_or(Value::Null),
        "popularity": m.get("members").cloned().unwrap_or(Value::Null),
        "cover_image": m.get("images").and_then(|i| i.get("jpg")).and_then(|j| j.get("large_image_url").or_else(|| j.get("image_url"))).cloned().unwrap_or(Value::Null),
        "studio": m.get("studios").and_then(Value::as_array).and_then(|a| a.first()).and_then(|s| s.get("name")).cloned().unwrap_or(Value::Null),
        "source_material": m.get("source").and_then(Value::as_str).map(|s| s.to_lowercase()),
        "start_date": start,
        "end_date": end,
        "genres": genres
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_anilist_and_filters_relations_to_prequel_sequel_anime() {
        let media = json!({
            "id": 154587,
            "idMal": 52991,
            "title": { "romaji": "Sousou no Frieren", "english": "Frieren: Beyond Journey's End", "native": "葬送のフリーレン" },
            "description": "<i>Epic</i> fantasy journey.",
            "seasonYear": 2023,
            "season": "FALL",
            "status": "FINISHED",
            "format": "TV",
            "averageScore": 93,
            "genres": ["Adventure", "Drama"],
            "startDate": { "year": 2023, "month": 9, "day": 29 },
            "isAdult": false,
            "relations": {
                "edges": [
                    { "relationType": "SEQUEL", "node": { "id": 2, "type": "ANIME", "format": "TV", "title": { "english": "Frieren S2" } } },
                    { "relationType": "ADAPTATION", "node": { "id": 3, "type": "MANGA", "title": { "english": "Frieren Manga" } } }
                ]
            }
        });
        let norm = normalize_anilist_media(&media);
        assert_eq!(norm["status"], "finished");
        assert_eq!(norm["type"], "tv");
        assert_eq!(norm["score"], 9.3);
        assert_eq!(norm["synopsis"], "Epic fantasy journey.");
        assert_eq!(norm["start_date"], "2023-09-29");
        assert_eq!(norm["relations"].as_array().unwrap().len(), 1);
    }
}

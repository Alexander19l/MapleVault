use serde::Serialize;
use std::collections::HashMap;

use crate::db::{Database, DbError};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecommendedAnime {
    pub id: i64,
    pub title: String,
    #[serde(rename = "cover_image")]
    pub cover_image: String,
    pub studio: String,
    pub score: Option<f64>,
    pub genres: Vec<String>,
    pub match_score: f64,
    pub reason: String,
}

fn split_genres(raw: Option<String>) -> Vec<String> {
    raw.unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

pub async fn get_local_recommendations(db: &Database) -> Result<Vec<RecommendedAnime>, DbError> {
    db.run(|conn| {
        let mut likes_stmt = conn.prepare(
            "SELECT ul.anime_id, ul.user_score, ul.favorite, a.studio
             FROM user_list ul
             JOIN anime a ON ul.anime_id = a.id
             WHERE ul.user_score >= 7 OR ul.favorite = 1",
        )?;
        let likes: Vec<(i64, Option<f64>, i64, Option<String>)> = likes_stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<Vec<_>, _>>()?;

        if likes.is_empty() {
            let mut top_stmt = conn.prepare(
                "SELECT a.id, a.title, a.cover_image, a.studio, a.score,
                        GROUP_CONCAT(DISTINCT g.name) as genres_joined
                 FROM anime a
                 LEFT JOIN user_list ul ON a.id = ul.anime_id
                 LEFT JOIN anime_genres ag ON a.id = ag.anime_id
                 LEFT JOIN genres g ON ag.genre_id = g.id
                 WHERE ul.id IS NULL
                   AND COALESCE(a.is_adult, 0) = 0
                   AND a.id NOT IN (SELECT anime_id FROM anime_genres ag2 JOIN genres g2 ON ag2.genre_id = g2.id WHERE g2.name = 'Hentai')
                 GROUP BY a.id
                 ORDER BY a.score DESC, a.popularity DESC
                 LIMIT 5",
            )?;
            let top = top_stmt
                .query_map([], |r| {
                    Ok(RecommendedAnime {
                        id: r.get(0)?,
                        title: r.get(1)?,
                        cover_image: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        studio: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                        score: r.get(4)?,
                        genres: split_genres(r.get(5)?),
                        match_score: 0.0,
                        reason: "Basado en las series mejor valoradas del catálogo.".to_string(),
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            return Ok(top);
        }

        let mut g_stmt = conn.prepare(
            "SELECT ul.anime_id, g.name
             FROM user_list ul
             JOIN anime_genres ag ON ul.anime_id = ag.anime_id
             JOIN genres g ON ag.genre_id = g.id
             WHERE ul.user_score >= 7 OR ul.favorite = 1",
        )?;
        let mut genres_by_anime: HashMap<i64, Vec<String>> = HashMap::new();
        for row in g_stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
            let (anime_id, gname) = row?;
            genres_by_anime.entry(anime_id).or_default().push(gname);
        }

        let mut genre_counts: HashMap<String, f64> = HashMap::new();
        let mut studio_counts: HashMap<String, f64> = HashMap::new();

        for (anime_id, score_opt, fav, studio_opt) in likes {
            let fav_base = if fav != 0 { 2.0 } else { 1.0 };
            let score_bonus = match score_opt {
                Some(s) if s > 0.0 => (s - 6.0) / 2.0,
                _ => 0.0,
            };
            let weight = fav_base + score_bonus;

            if let Some(genres) = genres_by_anime.get(&anime_id) {
                for g in genres {
                    *genre_counts.entry(g.clone()).or_insert(0.0) += weight;
                }
            }
            if let Some(studio) = studio_opt.filter(|s| !s.trim().is_empty()) {
                *studio_counts.entry(studio).or_insert(0.0) += weight;
            }
        }

        let mut cand_stmt = conn.prepare(
            "SELECT a.id, a.title, a.cover_image, a.studio, a.score, a.popularity,
                    GROUP_CONCAT(DISTINCT g.name) as genres_joined
             FROM anime a
             LEFT JOIN user_list ul ON a.id = ul.anime_id
             LEFT JOIN anime_genres ag ON a.id = ag.anime_id
             LEFT JOIN genres g ON ag.genre_id = g.id
             WHERE ul.id IS NULL
               AND COALESCE(a.is_adult, 0) = 0
               AND a.id NOT IN (SELECT anime_id FROM anime_genres ag2 JOIN genres g2 ON ag2.genre_id = g2.id WHERE g2.name = 'Hentai')
             GROUP BY a.id
             ORDER BY a.score DESC, a.popularity DESC, a.id DESC
             LIMIT 2000",
        )?;

        let mut results: Vec<RecommendedAnime> = cand_stmt
            .query_map([], |r| {
                let id: i64 = r.get(0)?;
                let title: String = r.get(1)?;
                let cover_image = r.get::<_, Option<String>>(2)?.unwrap_or_default();
                let studio = r.get::<_, Option<String>>(3)?.unwrap_or_default();
                let score: Option<f64> = r.get(4)?;
                let genres = split_genres(r.get(6)?);

                let mut match_score = 0.0f64;
                let mut matched_genres: Vec<String> = Vec::new();
                for g in &genres {
                    if let Some(&w) = genre_counts.get(g) {
                        match_score += w * 2.0;
                        matched_genres.push(g.clone());
                    }
                }
                let mut matched_studio = false;
                if !studio.is_empty() {
                    if let Some(&sw) = studio_counts.get(&studio) {
                        match_score += sw * 3.0;
                        matched_studio = true;
                    }
                }
                if let Some(s) = score {
                    if s > 0.0 {
                        match_score += s;
                    }
                }

                let reason = if !matched_genres.is_empty() && matched_studio {
                    format!(
                        "Porque te gustan los géneros {} y el estudio {}.",
                        matched_genres.iter().take(2).cloned().collect::<Vec<_>>().join(" y "),
                        studio
                    )
                } else if !matched_genres.is_empty() {
                    format!(
                        "Por tu interés en los géneros {}.",
                        matched_genres.iter().take(2).cloned().collect::<Vec<_>>().join(" y ")
                    )
                } else if matched_studio {
                    format!("Por tus calificaciones positivas a series del estudio {studio}.")
                } else if score.unwrap_or(0.0) >= 8.5 {
                    format!(
                        "Una de las series mejor calificadas del catálogo local ({}).",
                        score.unwrap()
                    )
                } else {
                    "Recomendado para ti.".to_string()
                };

                Ok(RecommendedAnime {
                    id,
                    title,
                    cover_image,
                    studio,
                    score,
                    genres,
                    match_score,
                    reason,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        results.sort_by(|a, b| b.match_score.partial_cmp(&a.match_score).unwrap_or(std::cmp::Ordering::Equal));
        results.truncate(5);
        Ok(results)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use tempfile::tempdir;

    #[tokio::test]
    async fn recommends_top_rated_when_empty_and_personalized_with_likes() {
        let dir = tempdir().unwrap();
        let db = Database::open(dir.path().join("database.sqlite")).unwrap();
        db.init_schema().await.unwrap();

        db.run(|conn| {
            conn.execute("INSERT INTO genres (name) VALUES ('Action'), ('Drama')", [])?;
            let action_id: i64 = conn.query_row("SELECT id FROM genres WHERE name='Action'", [], |r| r.get(0))?;
            let drama_id: i64 = conn.query_row("SELECT id FROM genres WHERE name='Drama'", [], |r| r.get(0))?;

            conn.execute("INSERT INTO anime (title, studio, score, popularity) VALUES ('Seed', 'Madhouse', 9.0, 100)", [])?;
            let seed_id = conn.last_insert_rowid();
            conn.execute("INSERT INTO anime_genres (anime_id, genre_id) VALUES (?1, ?2)", params![seed_id, action_id])?;

            conn.execute("INSERT INTO anime (title, studio, score, popularity) VALUES ('Match', 'Madhouse', 8.0, 50)", [])?;
            let match_id = conn.last_insert_rowid();
            conn.execute("INSERT INTO anime_genres (anime_id, genre_id) VALUES (?1, ?2)", params![match_id, action_id])?;

            conn.execute("INSERT INTO anime (title, studio, score, popularity) VALUES ('Other', 'OtherStudio', 8.8, 80)", [])?;
            let other_id = conn.last_insert_rowid();
            conn.execute("INSERT INTO anime_genres (anime_id, genre_id) VALUES (?1, ?2)", params![other_id, drama_id])?;
            Ok(())
        })
        .await
        .unwrap();

        let empty_recs = get_local_recommendations(&db).await.unwrap();
        assert_eq!(empty_recs[0].title, "Seed");
        assert_eq!(empty_recs[0].match_score, 0.0);

        db.run(|conn| {
            conn.execute("INSERT INTO user_list (anime_id, watch_status, favorite, user_score) VALUES (1, 'completed', 1, 10)", [])?;
            Ok(())
        })
        .await
        .unwrap();

        let recs = get_local_recommendations(&db).await.unwrap();
        assert_eq!(recs[0].title, "Match");
        assert!(recs[0].reason.contains("Action"));
        assert!(recs[0].reason.contains("Madhouse"));
    }
}

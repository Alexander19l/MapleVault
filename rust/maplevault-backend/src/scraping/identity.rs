use regex::Regex;
use serde::Serialize;
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AnimeTitleCandidate {
    pub slug: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AnimeTitleMatch {
    pub candidate: AnimeTitleCandidate,
    pub score: f64,
    pub matched_alias: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct LocalAnimeIdentity {
    pub external_id: Option<i64>,
    pub source: Option<String>,
    pub mal_id: Option<i64>,
    pub title: Option<String>,
    pub title_romaji: Option<String>,
    pub title_english: Option<String>,
    pub year: Option<i64>,
    pub anime_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ProviderMediaIdentity {
    pub title: String,
    pub alt_titles: Vec<String>,
    pub mal_id: Option<i64>,
    pub start_date: Option<String>,
    pub category_name: Option<String>,
    pub category_slug: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct IdentityValidation {
    pub matches: bool,
    pub reason: &'static str,
    pub expected_mal_id: Option<i64>,
}

const LOW_SIGNAL_TOKENS: &[&str] = &["a", "an", "mini", "no", "of", "the", "x"];

fn canonicalize_season(input: &str) -> String {
    let mut result = input.to_string();
    let trailing_re = Regex::new(r"^(.*\S)\s+(\d{1,2})\s*$").unwrap();
    let format_re =
        Regex::new(r"(?i)\b(?:season|temporada|movie|film|cour|part|ova|ona|special)\s*$").unwrap();
    if let Some(caps) = trailing_re.captures(&result.clone()) {
        let prefix = caps[1].trim();
        let num: u32 = caps[2].parse().unwrap_or(0);
        if (2..=20).contains(&num) && !format_re.is_match(prefix) {
            result = format!("{prefix} season {num}");
        }
    }

    let ordinals = [
        ("first", "1"),
        ("second", "2"),
        ("third", "3"),
        ("fourth", "4"),
        ("fifth", "5"),
        ("sixth", "6"),
        ("seventh", "7"),
        ("eighth", "8"),
        ("ninth", "9"),
        ("tenth", "10"),
    ];
    for (word, num) in ordinals {
        let re = Regex::new(&format!(r"\b{word}\s+season\b")).unwrap();
        result = re.replace_all(&result, format!("season {num}")).to_string();
    }
    let ord_num_re = Regex::new(r"\b(\d+)(?:st|nd|rd|th)\s+season\b").unwrap();
    result = ord_num_re.replace_all(&result, "season $1").to_string();
    let temp_re = Regex::new(r"\btemporada\s+(\d+)\b").unwrap();
    result = temp_re.replace_all(&result, "season $1").to_string();
    let cour_re = Regex::new(r"\bcour\s+(\d+)\b").unwrap();
    result = cour_re.replace_all(&result, "part $1").to_string();
    let s_re = Regex::new(r"\bseason\s+(\d+)\b").unwrap();
    s_re.replace_all(&result, "season-$1").to_string()
}

pub fn normalize_anime_title(value: &str) -> String {
    let lower = value
        .to_lowercase()
        .replace(['á', 'à', 'ä', 'â'], "a")
        .replace(['é', 'è', 'ë', 'ê'], "e")
        .replace(['í', 'ì', 'ï', 'î'], "i")
        .replace(['ó', 'ò', 'ö', 'ô'], "o")
        .replace(['ú', 'ù', 'ü', 'û'], "u")
        .replace('ñ', "n");
    let canon = canonicalize_season(&lower).replace('&', " and ");
    let non_alnum = Regex::new(r"[^a-z0-9]+").unwrap();
    let spaces = Regex::new(r"\s+").unwrap();
    let replaced = non_alnum.replace_all(&canon, " ");
    spaces.replace_all(&replaced, " ").trim().to_string()
}

fn comparison_tokens(value: &str) -> HashSet<String> {
    normalize_anime_title(value)
        .split_whitespace()
        .filter(|t| !LOW_SIGNAL_TOKENS.contains(t))
        .map(str::to_string)
        .collect()
}

fn get_season_number(normalized_title: &str) -> u32 {
    let re = Regex::new(r"\bseason\s+(\d{1,2})\b").unwrap();
    re.captures(normalized_title)
        .and_then(|c| c[1].parse::<u32>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(1)
}

const SPINOFF_OR_SEASON_RE_WORDS: &[&str] = &[
    "season", "temporada", "movie", "film", "pelicula", "ova", "ona",
    "special", "especial", "recap", "chibi", "mini", "gaiden", "another",
    "spinoff", "spin", "part", "cour",
];

fn remainder_introduces_variant(remainder: &str) -> bool {
    let rem_tokens: HashSet<&str> = remainder.split_whitespace().collect();
    if SPINOFF_OR_SEASON_RE_WORDS.iter().any(|w| rem_tokens.contains(w)) {
        return true;
    }
    let trimmed = remainder.trim();
    if matches!(trimmed, "ii" | "iii" | "iv" | "v") {
        return true;
    }
    false
}

pub fn score_anime_title_match(alias: &str, candidate_title: &str) -> f64 {
    let na = normalize_anime_title(alias);
    let nc = normalize_anime_title(candidate_title);
    if na.is_empty() || nc.is_empty() {
        return 0.0;
    }
    if get_season_number(&na) != get_season_number(&nc) {
        return 0.0;
    }
    if na == nc {
        return 1.0;
    }
    if na.replace(' ', "") == nc.replace(' ', "") {
        return 0.99;
    }

    let at = comparison_tokens(alias);
    let ct = comparison_tokens(candidate_title);
    if at.is_empty() || ct.is_empty() {
        return 0.0;
    }

    // Safe light-novel / subtitle colon-prefix match (e.g. "Kyouran Reijou Nia Liston" vs full LN title)
    if let Some((prefix, _)) = candidate_title.split_once(':') {
        let np = normalize_anime_title(prefix);
        if !np.is_empty() && np == na && at.len() >= 2 {
            let rem = nc.strip_prefix(&na).unwrap_or("").trim();
            if !remainder_introduces_variant(rem) {
                return 0.90;
            }
        }
    }
    if (at.len() >= 3 || na.len() >= 14) && nc.starts_with(&format!("{na} ")) {
        let rem = &nc[na.len()..];
        if !remainder_introduces_variant(rem) {
            return 0.86;
        }
    }
    // Symmetric case: alias carries full LN subtitle while candidate uses short title
    if (ct.len() >= 3 || nc.len() >= 14) && na.starts_with(&format!("{nc} ")) {
        let rem = &na[nc.len()..];
        if !remainder_introduces_variant(rem) {
            return 0.85;
        }
    }

    let shared = at.intersection(&ct).count() as f64;
    let candidate_coverage = shared / ct.len() as f64;
    let alias_coverage = shared / at.len() as f64;
    let dice = (2.0 * shared) / (at.len() as f64 + ct.len() as f64);
    if candidate_coverage < 0.95 || alias_coverage < 0.62 || dice < 0.78 {
        return 0.0;
    }
    dice.min(0.99)
}

pub fn find_best_anime_title_match(
    aliases: &[&str],
    candidates: &[AnimeTitleCandidate],
) -> Option<AnimeTitleMatch> {
    let alias_seasons: HashSet<u32> = aliases
        .iter()
        .filter(|a| !a.trim().is_empty())
        .map(|a| get_season_number(&normalize_anime_title(a)))
        .filter(|&s| s > 1)
        .collect();
    let expected_season = if alias_seasons.len() == 1 {
        alias_seasons.into_iter().next()
    } else {
        None
    };

    let mut best: Option<AnimeTitleMatch> = None;
    for candidate in candidates {
        if candidate.slug.is_empty() || candidate.title.is_empty() {
            continue;
        }
        if let Some(exp) = expected_season {
            if get_season_number(&normalize_anime_title(&candidate.title)) != exp {
                continue;
            }
        }
        for alias in aliases {
            if alias.trim().is_empty() {
                continue;
            }
            let score = score_anime_title_match(alias, &candidate.title);
            if score > 0.0 && best.as_ref().map(|b| score > b.score).unwrap_or(true) {
                best = Some(AnimeTitleMatch {
                    candidate: candidate.clone(),
                    score,
                    matched_alias: alias.to_string(),
                });
            }
        }
    }
    best
}

pub fn is_anime_title_match(aliases: &[&str], candidate_title: &str) -> bool {
    find_best_anime_title_match(
        aliases,
        &[AnimeTitleCandidate {
            slug: "validation-only".to_string(),
            title: candidate_title.to_string(),
        }],
    )
    .is_some()
}

pub fn validate_anime_av1_identity(
    anime: &LocalAnimeIdentity,
    media: &ProviderMediaIdentity,
) -> IdentityValidation {
    let expected_mal_id = anime.mal_id.filter(|&id| id > 0).or_else(|| {
        let src = anime.source.as_deref().unwrap_or("").to_lowercase();
        if src.contains("myanimelist") || src == "mal" || src.contains("jikan") {
            anime.external_id.filter(|&id| id > 0)
        } else {
            None
        }
    });
    let provider_mal_id = media.mal_id.filter(|&id| id > 0);

    if let (Some(exp), Some(prov)) = (expected_mal_id, provider_mal_id) {
        return IdentityValidation {
            matches: exp == prov,
            reason: if exp == prov {
                "mal_id_match"
            } else {
                "mal_id_mismatch"
            },
            expected_mal_id,
        };
    }

    let aliases: Vec<&str> = [
        anime.title.as_deref(),
        anime.title_romaji.as_deref(),
        anime.title_english.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.trim().is_empty())
    .collect();

    let mut provider_title_match = is_anime_title_match(&aliases, &media.title);
    if !provider_title_match {
        for alt in &media.alt_titles {
            if !alt.trim().is_empty() && is_anime_title_match(&aliases, alt) {
                provider_title_match = true;
                break;
            }
        }
    }
    if !provider_title_match {
        return IdentityValidation {
            matches: false,
            reason: "title_mismatch",
            expected_mal_id,
        };
    }

    let mut corroborated = 0u32;
    let year_re = Regex::new(r"^(\d{4})").unwrap();
    let prov_year = media
        .start_date
        .as_deref()
        .and_then(|d| year_re.captures(d))
        .and_then(|c| c[1].parse::<i64>().ok());

    if let (Some(local_year), Some(py)) = (anime.year.filter(|&y| y > 0), prov_year) {
        if local_year != py {
            return IdentityValidation {
                matches: false,
                reason: "year_mismatch",
                expected_mal_id,
            };
        }
        corroborated += 1;
    }

    let local_type = anime.anime_type.as_deref().map(|t| match t.to_lowercase().trim() {
        "tv" | "tv_special" => "tv",
        "movie" | "pelicula" => "movie",
        "ova" => "ova",
        "ona" => "ona",
        "special" => "special",
        other => other,
    }.to_string());

    let cat_combined = format!(
        "{} {}",
        media.category_slug.as_deref().unwrap_or(""),
        media.category_name.as_deref().unwrap_or("")
    )
    .to_lowercase();
    let prov_type = if cat_combined.trim().is_empty() {
        None
    } else if cat_combined.contains("pelicula") || cat_combined.contains("movie") {
        Some("movie")
    } else if cat_combined.contains("tv") {
        Some("tv")
    } else if cat_combined.contains("ona") {
        Some("ona")
    } else if cat_combined.contains("ova") {
        Some("ova")
    } else if cat_combined.contains("special") || cat_combined.contains("especial") {
        Some("special")
    } else {
        None
    };

    if let (Some(lt), Some(pt)) = (local_type.as_deref(), prov_type) {
        if lt != pt {
            return IdentityValidation {
                matches: false,
                reason: "type_mismatch",
                expected_mal_id,
            };
        }
        corroborated += 1;
    }

    if corroborated == 0 {
        return IdentityValidation {
            matches: false,
            reason: "insufficient_metadata",
            expected_mal_id,
        };
    }

    IdentityValidation {
        matches: true,
        reason: "corroborated_metadata",
        expected_mal_id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_identity_rejects_cross_season_and_corroborates_metadata() {
        let local = LocalAnimeIdentity {
            external_id: Some(154587),
            source: Some("AniList".to_string()),
            mal_id: Some(52991),
            title: Some("Frieren: Beyond Journey's End".to_string()),
            title_romaji: Some("Sousou no Frieren".to_string()),
            title_english: None,
            year: Some(2023),
            anime_type: Some("tv".to_string()),
        };

        let wrong_season = ProviderMediaIdentity {
            title: "Sousou no Frieren Season 2".to_string(),
            alt_titles: vec![],
            mal_id: None,
            start_date: Some("2023-09-29".to_string()),
            category_name: Some("TV".to_string()),
            category_slug: Some("tv".to_string()),
        };
        assert_eq!(validate_anime_av1_identity(&local, &wrong_season).reason, "title_mismatch");

        let exact = ProviderMediaIdentity {
            title: "Sousou no Frieren".to_string(),
            alt_titles: vec![],
            mal_id: Some(52991),
            start_date: Some("2023-09-29".to_string()),
            category_name: Some("TV".to_string()),
            category_slug: Some("tv".to_string()),
        };
        assert!(validate_anime_av1_identity(&local, &exact).matches);

        let expected_s2 = find_best_anime_title_match(
            &["Frieren", "Frieren 2nd Season"],
            &[
                AnimeTitleCandidate { slug: "frieren".to_string(), title: "Frieren".to_string() },
                AnimeTitleCandidate { slug: "frieren-2".to_string(), title: "Frieren Season 2".to_string() },
            ],
        )
        .unwrap();
        assert_eq!(expected_s2.candidate.slug, "frieren-2");
    }

    #[test]
    fn matches_light_novel_full_title_for_nia_liston_and_rejects_spinoffs() {
        let local = LocalAnimeIdentity {
            external_id: Some(206949),
            source: Some("AniList".to_string()),
            mal_id: Some(63382),
            title: Some("Kyouran Reijou Nia Liston".to_string()),
            title_romaji: Some("Kyouran Reijou Nia Liston".to_string()),
            title_english: Some("Nia Liston: The Merciless Maiden".to_string()),
            year: Some(2026),
            anime_type: Some("tv".to_string()),
        };

        let ln_full = "Kyouran Reijou Nia Liston: Byoujaku Reijou ni Tensei Shita Kamigoroshi no Bujin no Karei Naru Musouroku";
        assert!(score_anime_title_match("Kyouran Reijou Nia Liston", ln_full) >= 0.85);
        assert_eq!(
            score_anime_title_match("Kyouran Reijou Nia Liston", "Kyouran Reijou Nia Liston Season 2"),
            0.0
        );
        assert_eq!(
            score_anime_title_match("Kyouran Reijou Nia Liston", "Kyouran Reijou Nia Liston OVA"),
            0.0
        );

        let prov_with_mal = ProviderMediaIdentity {
            title: ln_full.to_string(),
            alt_titles: vec!["Nia Liston: The Merciless Maiden".to_string()],
            mal_id: Some(63382),
            start_date: Some("2026-10-01".to_string()),
            category_name: Some("TV".to_string()),
            category_slug: Some("tv".to_string()),
        };
        assert!(validate_anime_av1_identity(&local, &prov_with_mal).matches);

        let prov_via_aka = ProviderMediaIdentity {
            title: "Completely Different Subtitle".to_string(),
            alt_titles: vec!["Nia Liston: The Merciless Maiden".to_string()],
            mal_id: None,
            start_date: Some("2026-10-01".to_string()),
            category_name: Some("TV".to_string()),
            category_slug: Some("tv".to_string()),
        };
        assert!(validate_anime_av1_identity(&local, &prov_via_aka).matches);
    }
}

use regex::Regex;
use serde_json::{Map, Value};
use std::sync::OnceLock;

#[derive(Debug, Clone)]
pub struct NlpResult {
    pub intent: String,
    pub engine: String,
    pub language: String,
    pub sanitized: bool,
    pub entities: Map<String, Value>,
}

pub fn normalize_entity_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = false;
    for ch in input.to_lowercase().chars() {
        let mapped = match ch {
            'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            c if c.is_whitespace() => ' ',
            c => c,
        };
        if mapped == ' ' {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(mapped);
            prev_space = false;
        }
    }
    out.trim().to_string()
}

fn detect_language(message: &str) -> &'static str {
    let n = format!(" {} ", normalize_entity_text(message));
    const EN: &[&str] = &[" the ", " my ", " show ", " find ", " search ", " rate ", " remove ", " watch ", " recommend ", " help "];
    const ES: &[&str] = &[" el ", " la ", " mi ", " busca ", " catalogo ", " capitulo ", " episodio ", " recomiendame ", " ayuda ", " quiero ", " doy "];
    let en_score = EN.iter().filter(|w| n.contains(*w)).count();
    let es_score = ES.iter().filter(|w| n.contains(*w)).count();
    if en_score > es_score { "en" } else { "es" }
}

fn clean_reference(raw: &str) -> String {
    raw.trim()
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '.' | ',' | '?' | '!' | '¿' | '¡' | ':' | ';'))
        .trim()
        .to_string()
}

fn extract_status(norm: &str) -> Option<&'static str> {
    if Regex::new(r"\b(viendo|mirando|en progreso|watching)\b").unwrap().is_match(norm) {
        Some("watching")
    } else if Regex::new(r"\b(pendiente|pendientes|por ver|plan to watch|watchlist)\b").unwrap().is_match(norm) {
        Some("plan_to_watch")
    } else if Regex::new(r"\b(completado|completada|completados|terminado|terminada|finalizado|finalizada|vista|visto|vistas|vistos|completed|finished)\b").unwrap().is_match(norm) {
        Some("completed")
    } else if Regex::new(r"\b(pausado|pausada|en pausa|on hold|paused)\b").unwrap().is_match(norm) {
        Some("on_hold")
    } else if Regex::new(r"\b(abandonado|abandonada|dropped)\b").unwrap().is_match(norm) {
        Some("dropped")
    } else {
        None
    }
}

fn extract_format(norm: &str) -> Option<&'static str> {
    if Regex::new(r"\b(pelicula|peliculas|movie|movies|film)\b").unwrap().is_match(norm) {
        Some("movie")
    } else if Regex::new(r"\b(ova|ovas)\b").unwrap().is_match(norm) {
        Some("ova")
    } else if Regex::new(r"\b(ona|onas)\b").unwrap().is_match(norm) {
        Some("ona")
    } else if Regex::new(r"\b(especial|especiales|special|specials)\b").unwrap().is_match(norm) {
        Some("special")
    } else if Regex::new(r"\b(donghua)\b").unwrap().is_match(norm) {
        Some("donghua")
    } else if Regex::new(r"\b(tv|serie|series)\b").unwrap().is_match(norm) {
        Some("tv")
    } else {
        None
    }
}

fn extract_duration_pref(norm: &str) -> Option<&'static str> {
    if Regex::new(r"\b(corto|corta|cortos|cortas|short)\b").unwrap().is_match(norm) {
        Some("short")
    } else if Regex::new(r"\b(largo|larga|largos|largas|long)\b").unwrap().is_match(norm) {
        Some("long")
    } else if Regex::new(r"\b(medio|media|medium)\b").unwrap().is_match(norm) {
        Some("medium")
    } else {
        None
    }
}

fn extract_genre(norm: &str) -> Option<&'static str> {
    const MAP: &[(&[&str], &str)] = &[
        (&["accion", "action"], "Action"),
        (&["aventura", "adventure"], "Adventure"),
        (&["comedia", "comedy"], "Comedy"),
        (&["drama"], "Drama"),
        (&["fantasia", "fantasy"], "Fantasy"),
        (&["terror", "horror"], "Horror"),
        (&["mecha"], "Mecha"),
        (&["musica", "music"], "Music"),
        (&["misterio", "mystery"], "Mystery"),
        (&["psicologico", "psychological"], "Psychological"),
        (&["romance", "romantica", "romantico"], "Romance"),
        (&["ciencia ficcion", "sci-fi", "scifi", "sci fi"], "Sci-Fi"),
        (&["slice of life", "recuentos de la vida", "cotidiano"], "Slice of Life"),
        (&["deportes", "sports"], "Sports"),
        (&["sobrenatural", "supernatural"], "Supernatural"),
        (&["thriller", "suspenso"], "Thriller"),
        (&["isekai"], "Isekai"),
        (&["seinen"], "Seinen"),
        (&["shounen", "shonen"], "Shounen"),
        (&["shoujo", "shojo"], "Shoujo"),
        (&["ecchi"], "Ecchi"),
    ];
    for (aliases, canonical) in MAP {
        for alias in *aliases {
            let pat = format!(r"\b{}\b", regex::escape(alias));
            if Regex::new(&pat).unwrap().is_match(norm) {
                return Some(canonical);
            }
        }
    }
    None
}

fn extract_studio(norm: &str) -> Option<&'static str> {
    const STUDIOS: &[(&str, &str)] = &[
        ("madhouse", "Madhouse"),
        ("mappa", "MAPPA"),
        ("ufotable", "ufotable"),
        ("wit studio", "Wit Studio"),
        ("bones", "Bones"),
        ("kyoto animation", "Kyoto Animation"),
        ("kyoani", "Kyoto Animation"),
        ("a-1 pictures", "A-1 Pictures"),
        ("cloverworks", "CloverWorks"),
        ("trigger", "Trigger"),
        ("production i.g", "Production I.G"),
        ("ghibli", "Studio Ghibli"),
        ("shaft", "Shaft"),
        ("toei", "Toei Animation"),
        ("pierrot", "Studio Pierrot"),
        ("sunrise", "Sunrise"),
    ];
    for (pat, label) in STUDIOS {
        if norm.contains(pat) {
            return Some(label);
        }
    }
    None
}

fn extract_tone_tags(norm: &str) -> (Vec<String>, Vec<String>) {
    const TAGS: &[(&[&str], &str)] = &[
        (&["oscuro", "oscura", "dark"], "dark"),
        (&["ligero", "ligera", "chill", "tranquilo", "wholesome"], "wholesome"),
        (&["comedia", "gracioso", "funny"], "comedy"),
        (&["romance", "romantico", "romantica"], "romance_focus"),
        (&["intenso", "epico", "epic"], "intense"),
        (&["misterioso", "misterio"], "mystery"),
    ];
    let mut preferred = Vec::new();
    let mut disliked = Vec::new();
    for (aliases, tag) in TAGS {
        for a in *aliases {
            let neg_pat = format!(r"\b(?:sin|evita|evitar|no quiero|no me gusta|no me recomiendes)\s+(?:mucho\s+)?{}\b", regex::escape(a));
            let pos_pat = format!(r"\b{}\b", regex::escape(a));
            if Regex::new(&neg_pat).unwrap().is_match(norm) {
                if !disliked.contains(&tag.to_string()) {
                    disliked.push(tag.to_string());
                }
            } else if Regex::new(&pos_pat).unwrap().is_match(norm)
                && !preferred.contains(&tag.to_string())
            {
                preferred.push(tag.to_string());
            }
        }
    }
    (preferred, disliked)
}

fn extract_season_numbers(norm: &str) -> Vec<i64> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\b(?:temporadas?|seasons?|s)\s*([0-9,\syeand]+)").unwrap());
    let num_re = Regex::new(r"\d{1,2}").unwrap();
    let mut out = Vec::new();
    if let Some(caps) = re.captures(norm) {
        for m in num_re.find_iter(&caps[1]) {
            if let Ok(n) = m.as_str().parse::<i64>() {
                if (1..=30).contains(&n) && !out.contains(&n) {
                    out.push(n);
                }
            }
        }
    }
    out
}

pub fn parse_intent_regex(message: &str) -> NlpResult {
    let norm = normalize_entity_text(message);
    let mut entities = Map::new();

    let status = extract_status(&norm);
    if let Some(s) = status {
        entities.insert("status".to_string(), Value::String(s.to_string()));
    }
    if Regex::new(r"\b(online|internet|anilist|myanimelist|mal|kitsu)\b").unwrap().is_match(&norm) {
        entities.insert("source".to_string(), Value::String("online".to_string()));
    } else if Regex::new(r"\b(local|catalogo|biblioteca)\b").unwrap().is_match(&norm) {
        entities.insert("source".to_string(), Value::String("local".to_string()));
    }
    if let Some(fmt) = extract_format(&norm) {
        entities.insert("format".to_string(), Value::String(fmt.to_string()));
    }
    if let Some(dur) = extract_duration_pref(&norm) {
        entities.insert("durationPreference".to_string(), Value::String(dur.to_string()));
    }
    if let Some(studio) = extract_studio(&norm) {
        entities.insert("studio".to_string(), Value::String(studio.to_string()));
    }
    if let Some(genre) = extract_genre(&norm) {
        entities.insert("genre".to_string(), Value::String(genre.to_string()));
    }
    let (tone_pos, tone_neg) = extract_tone_tags(&norm);
    if !tone_pos.is_empty() {
        entities.insert("toneTags".to_string(), Value::Array(tone_pos.iter().map(|s| Value::String(s.clone())).collect()));
    }
    if !tone_neg.is_empty() {
        entities.insert("dislikedToneTags".to_string(), Value::Array(tone_neg.iter().map(|s| Value::String(s.clone())).collect()));
    }
    if let Some(caps) = Regex::new(r"\b(19\d{2}|20\d{2})\b").unwrap().captures(&norm) {
        if let Ok(y) = caps[1].parse::<i64>() {
            entities.insert("year".to_string(), Value::from(y));
        }
    }
    if Regex::new(r"\b(invierno|winter)\b").unwrap().is_match(&norm) {
        entities.insert("season".to_string(), Value::String("winter".to_string()));
    } else if Regex::new(r"\b(primavera|spring)\b").unwrap().is_match(&norm) {
        entities.insert("season".to_string(), Value::String("spring".to_string()));
    } else if Regex::new(r"\b(verano|summer)\b").unwrap().is_match(&norm) {
        entities.insert("season".to_string(), Value::String("summer".to_string()));
    } else if Regex::new(r"\b(otono|fall)\b").unwrap().is_match(&norm) {
        entities.insert("season".to_string(), Value::String("fall".to_string()));
    }
    let seasons = extract_season_numbers(&norm);
    if !seasons.is_empty() {
        entities.insert("seasons".to_string(), Value::Array(seasons.iter().map(|n| Value::from(*n)).collect()));
    }

    let make = |intent: &str, ent: Map<String, Value>| NlpResult {
        intent: intent.to_string(),
        engine: "regex".to_string(),
        language: detect_language(message).to_string(),
        sanitized: true,
        entities: ent,
    };

    if Regex::new(r"\b(descargar|descarga|download|bajar)\b").unwrap().is_match(&norm) {
        return make("UNSUPPORTED_DOWNLOAD", entities);
    }
    if Regex::new(r"^(ayuda|help|comandos|que puedes hacer|que sabes hacer|capacidades)$").unwrap().is_match(&norm)
        || norm.contains("que puedes hacer")
        || norm.contains("lista de comandos")
    {
        return make("HELP", entities);
    }
    if Regex::new(r"\b(?:que demonios es|que es|what is)\s+(?:un\s+)?anime de recuentos de la vida\b").unwrap().is_match(&norm) {
        entities.insert("concept".to_string(), Value::String("slice_of_life".to_string()));
        return make("EXPLAIN_CONCEPT", entities);
    }
    if Regex::new(r"\b(muestrame mi perfil|perfil de usuario|que recuerdas|que generos me gustan|cual es mi genero favorito|show my full stats)\b").unwrap().is_match(&norm) {
        return make("RECALL_PREFERENCE", entities);
    }
    if Regex::new(r"\b(limpia|borra|quita|reinicia|reset)\s+(?:los\s+)?filtros\b").unwrap().is_match(&norm) {
        return make("CLEAR_SEARCH_FILTERS", entities);
    }

    // Compare two anime
    if let Some(caps) = Regex::new(r"(?:compara|compare)\s+(.+?)\s+(?:vs\.?|y|and|con)\s+(.+)$").unwrap().captures(&norm) {
        entities.insert("title_1".to_string(), Value::String(clean_reference(&caps[1])));
        entities.insert("title_2".to_string(), Value::String(clean_reference(&caps[2])));
        return make("COMPARE_ANIME", entities);
    }
    if let Some(caps) = Regex::new(r"(?:cual es mejor,?\s+)(.+?)\s+o\s+(.+)$").unwrap().captures(&norm) {
        entities.insert("title_1".to_string(), Value::String(clean_reference(&caps[1])));
        entities.insert("title_2".to_string(), Value::String(clean_reference(&caps[2])));
        return make("COMPARE_ANIME", entities);
    }

    // Watch order
    if let Some(caps) = Regex::new(r"(?:en que orden(?:\s+debo)?\s+ver|orden de|cronologia de)\s+(?:la\s+saga\s+)?(.+)$").unwrap().captures(&norm) {
        entities.insert("franchise".to_string(), Value::String(clean_reference(&caps[1])));
        return make("WATCH_ORDER", entities);
    }

    // Duplicates / stats (before VIEW_CATALOG so "analiza mi biblioteca" hits LIBRARY_STATS)
    if norm.contains("duplicado") {
        return make("FIND_DUPLICATES", entities);
    }
    if Regex::new(r"\b(analiza mi biblioteca|estadisticas|stats|cuantos animes tengo|resumen de mi biblioteca)\b").unwrap().is_match(&norm) {
        return make("LIBRARY_STATS", entities);
    }

    // Catalog view
    if Regex::new(r"\b(mi catalogo|ver catalogo|muestrame mi catalogo|mostrar catalogo|ver mi biblioteca|mi biblioteca|show my catalog|show my library)\b").unwrap().is_match(&norm)
        || norm == "catalogo"
    {
        return make("VIEW_CATALOG", entities);
    }

    // Pagination
    if let Some(caps) = Regex::new(r"\b(?:ir a la pagina|ve a la pagina|pagina|go to page|page)\s+(\d+)\b").unwrap().captures(&norm) {
        if let Ok(p) = caps[1].parse::<i64>() {
            entities.insert("page".to_string(), Value::from(p));
            return make("NAVIGATE_ACTIVE_PAGE", entities);
        }
    }
    if Regex::new(r"\b(pagina anterior|anterior pagina|previous page|prev page|atras)\b").unwrap().is_match(&norm) {
        return make("PREVIOUS_ACTIVE_PAGE", entities);
    }
    if Regex::new(r"\b(ver mas resultados|mas resultados|siguientes resultados|next results)\b").unwrap().is_match(&norm) {
        return make("CONTINUE_RESULTS", entities);
    }
    if Regex::new(r"\b(ver mas series|siguiente pagina|next page|mas series|mostrame mas|ver mas)\b").unwrap().is_match(&norm) {
        return make("CONTINUE_ACTIVE", entities);
    }

    // Rating action (e.g. "le doy un 9 de 10 a Frieren", "califica Frieren con 8", "rate Frieren 9")
    if let Some(caps) = Regex::new(r"(?:le doy|doy|ponle|puntuo|califica|puntua)\s+(?:un\s+)?(\d+(?:[.,]\d+)?)\s*(?:/\s*10|de\s*10)?\s+a\s+(.+)$").unwrap().captures(&norm) {
        let score: f64 = caps[1].replace(',', ".").parse().unwrap_or(-1.0);
        let r = clean_reference(&caps[2]);
        entities.insert("score".to_string(), Value::from(score));
        entities.insert("refIndexOrTitle".to_string(), Value::String(r.clone()));
        entities.insert("animeTitle".to_string(), Value::String(r));
        return make("RATE_ANIME", entities);
    }
    if let Some(caps) = Regex::new(r"(?:califica|puntua|rate)\s+(.+?)\s+(?:con\s+|a\s+|at\s+)?(\d+(?:[.,]\d+)?)(?:\s*(?:/|de)\s*10)?$").unwrap().captures(&norm) {
        let r = clean_reference(&caps[1]);
        let score: f64 = caps[2].replace(',', ".").parse().unwrap_or(-1.0);
        entities.insert("score".to_string(), Value::from(score));
        entities.insert("refIndexOrTitle".to_string(), Value::String(r.clone()));
        entities.insert("animeTitle".to_string(), Value::String(r));
        return make("RATE_ANIME", entities);
    }

    // Update status (e.g. "cambiar estado de Frieren a completado", "marca Frieren como viendo")
    if let Some(caps) = Regex::new(r"(?:cambiar estado de|cambia el estado de|pon|marca)\s+(.+?)\s+(?:a|como)\s+(viendo|mirando|pendiente|completado|completada|pausado|pausada|abandonado|abandonada|watching|completed|dropped|on hold)$").unwrap().captures(&norm) {
        let r = clean_reference(&caps[1]);
        let target_status = extract_status(&caps[2]).unwrap_or("plan_to_watch");
        entities.insert("refIndexOrTitle".to_string(), Value::String(r.clone()));
        entities.insert("animeTitle".to_string(), Value::String(r));
        entities.insert("status".to_string(), Value::String(target_status.to_string()));
        if norm.contains("temporada") || norm.contains("season") {
            return make("BATCH_UPDATE_STATUS", entities);
        }
        return make("UPDATE_STATUS", entities);
    }

    // Batch update status
    if !seasons.is_empty() && Regex::new(r"\b(marca|marcar|actualiza|pon)\b").unwrap().is_match(&norm) {
        if let Some(caps) = Regex::new(r"de\s+([^,]+?)(?:\s+como|\s+a|$)").unwrap().captures(&norm) {
            let r = clean_reference(&caps[1]);
            entities.insert("refIndexOrTitle".to_string(), Value::String(r.clone()));
            entities.insert("animeTitle".to_string(), Value::String(r));
            if !entities.contains_key("status") {
                entities.insert("status".to_string(), Value::String("completed".to_string()));
            }
            return make("BATCH_UPDATE_STATUS", entities);
        }
    }

    // Mark episode watched
    if let Some(caps) = Regex::new(r"(?:marca|marcar)\s+(?:el\s+)?(?:episodio|capitulo|ep|cap)\s+(\d+)\s+de\s+(.+?)(?:\s+como\s+visto|$)").unwrap().captures(&norm) {
        if let Ok(ep) = caps[1].parse::<i64>() {
            let r = clean_reference(&caps[2]);
            entities.insert("episodeNumber".to_string(), Value::from(ep));
            entities.insert("refIndexOrTitle".to_string(), Value::String(r.clone()));
            entities.insert("animeTitle".to_string(), Value::String(r));
            return make("MARK_EPISODE_WATCHED", entities);
        }
    }
    if Regex::new(r"\b(marca todo como visto|marcar todo como visto|mark all watched)\b").unwrap().is_match(&norm) {
        return make("MARK_ALL_WATCHED", entities);
    }

    // Clear user list
    if Regex::new(r"\b(borra|limpia|vacia|elimina|clear)\s+(?:toda\s+)?(?:mi\s+|my\s+)?(?:watchlist|lista personal|user list|lista)\b").unwrap().is_match(&norm) {
        return make("CLEAR_USER_LIST", entities);
    }

    // Remove from list vs delete from library
    if let Some(caps) = Regex::new(r"(?:quita|quitar|saca|remove)\s+(.+?)\s+(?:de mi lista|from my (?:watching |)list|de mi watchlist)").unwrap().captures(&norm) {
        let r = clean_reference(&caps[1]);
        entities.insert("refIndexOrTitle".to_string(), Value::String(r.clone()));
        entities.insert("animeTitle".to_string(), Value::String(r));
        return make("REMOVE_FROM_LIST", entities);
    }
    if let Some(caps) = Regex::new(r"^(?:elimina|eliminar|borra|borrar|delete)\s+(?:el\s+anime\s+|la\s+serie\s+)?(.+?)(?:\s+de\s+(?:mi\s+|la\s+)?(?:biblioteca|catalogo))?$").unwrap().captures(&norm) {
        let r = clean_reference(&caps[1]);
        if !r.is_empty() {
            entities.insert("refIndexOrTitle".to_string(), Value::String(r.clone()));
            entities.insert("animeTitle".to_string(), Value::String(r));
            return make("REMOVE_FROM_LIBRARY", entities);
        }
    }

    // Add to library
    if let Some(caps) = Regex::new(r"^(?:agrega|agregar|anade|anadir|importa|importar|add)\s+(.+?)(?:\s+a\s+(?:mi\s+)?(?:biblioteca|catalogo|pendientes|viendo|completados|lista))?$").unwrap().captures(&norm) {
        let r = clean_reference(&caps[1]);
        if !r.is_empty() {
            entities.insert("refIndexOrTitle".to_string(), Value::String(r.clone()));
            entities.insert("animeTitle".to_string(), Value::String(r));
            return make("ADD_TO_LIBRARY", entities);
        }
    }

    // Recommend similar
    if let Some(caps) = Regex::new(r"(?:recomiendame|recomendame|algo|animes?|series?)\s+(?:una\s+|un\s+)?(?:serie\s+|anime\s+)?(?:como|parecidos? a|similar(?:es)? a|like)\s+(.+)$").unwrap().captures(&norm) {
        let r = clean_reference(&caps[1]);
        entities.insert("refIndexOrTitle".to_string(), Value::String(r.clone()));
        entities.insert("animeTitle".to_string(), Value::String(r));
        return make("RECOMMEND_SIMILAR", entities);
    }

    // Remember dislike / preference
    if Regex::new(r"\b(no me gusta|no me gustan|odio|detesto|evita|no quiero|no me recomiendes|no sugieras)\b").unwrap().is_match(&norm) {
        return make("REMEMBER_DISLIKE", entities);
    }
    if Regex::new(r"\b(recuerda|graba|anota|prefiero|me gusta|me gustan|me encanta|me fascina)\b").unwrap().is_match(&norm) {
        return make("REMEMBER_PREFERENCE", entities);
    }

    // Info about a specific anime
    if let Some(caps) = Regex::new(r"^(?:info|informacion|detalles|ficha|sinopsis|de que trata)\s+(?:de\s+|sobre\s+)?(.+)$").unwrap().captures(&norm) {
        let r = clean_reference(&caps[1]);
        entities.insert("refIndexOrTitle".to_string(), Value::String(r.clone()));
        entities.insert("animeTitle".to_string(), Value::String(r));
        return make("SHOW_ANIME_INFO", entities);
    }

    // Sync intents
    if Regex::new(r"\b(cancela|cancelar|deten|detener|para|parar)\s+(?:la\s+)?sincronizacion\b").unwrap().is_match(&norm) {
        return make("CANCEL_SYNC", entities);
    }
    if Regex::new(r"\b(resumen|estado|progreso)\s+de\s+(?:la\s+)?sincronizacion\b").unwrap().is_match(&norm) {
        return make("SYNC_SUMMARY", entities);
    }
    if Regex::new(r"\b(sincroniza|sincronizar|sync)\b").unwrap().is_match(&norm) {
        return make("SYNC_LIBRARY", entities);
    }

    // Duplicates / stats
    if norm.contains("duplicado") {
        return make("FIND_DUPLICATES", entities);
    }
    if Regex::new(r"\b(analiza mi biblioteca|estadisticas|stats|cuantos animes tengo|resumen de mi biblioteca)\b").unwrap().is_match(&norm) {
        return make("LIBRARY_STATS", entities);
    }

    // Episode read queries
    if Regex::new(r"\b(siguiente|proximo)\s+(?:episodio|capitulo)\s+pendiente\b").unwrap().is_match(&norm) {
        return make("NEXT_PENDING_EPISODE", entities);
    }
    if Regex::new(r"\b(ultimo)\s+(?:episodio|capitulo)\s+(?:visto|que vi)\b").unwrap().is_match(&norm) {
        return make("LAST_WATCHED_EPISODE", entities);
    }
    if Regex::new(r"(capitulos?|episodios?).*pendientes|pendientes.*(capitulos?|episodios?)").unwrap().is_match(&norm) {
        return make("FILTER_EPISODES_PENDING", entities);
    }
    if Regex::new(r"(capitulos?|episodios?).*vistos|vistos.*(capitulos?|episodios?)").unwrap().is_match(&norm) {
        return make("FILTER_EPISODES_WATCHED", entities);
    }
    if let Some(caps) = Regex::new(r"(?:cuantos|ver|mostrar)\s+(?:capitulos|episodios)\s+(?:tiene\s+|de\s+)(.+)$").unwrap().captures(&norm) {
        entities.insert("animeTitle".to_string(), Value::String(clean_reference(&caps[1])));
        return make("SHOW_EPISODES", entities);
    }

    // Pending / completed list queries
    if Regex::new(r"\b(pendientes|viendo|en progreso)\b").unwrap().is_match(&norm)
        && Regex::new(r"\b(mis|ver|mostrar|lista|tengo|cuales)\b").unwrap().is_match(&norm)
    {
        return make("SEARCH_PENDING", entities);
    }
    if Regex::new(r"\b(completados|terminados|finalizados)\b").unwrap().is_match(&norm)
        && Regex::new(r"\b(mis|ver|mostrar|lista|tengo|cuales|he)\b").unwrap().is_match(&norm)
    {
        return make("SEARCH_COMPLETED", entities);
    }

    // Recommendations
    if Regex::new(r"\b(recomienda|recomiendame|recomendame|sugiere|sugiereme|que veo|recommend|suggest|siguiente recomendacion)\b").unwrap().is_match(&norm) {
        return make("RECOMMEND_GENERAL", entities);
    }

    // Search anime
    if let Some(caps) = Regex::new(r"^(?:busca|buscar|encuentra|search for|search|find)\s+(?:el\s+anime\s+|la\s+serie\s+)?(.+)$").unwrap().captures(&norm) {
        let q = clean_reference(&caps[1]);
        if !q.is_empty() {
            entities.insert("query".to_string(), Value::String(q.clone()));
            entities.insert("animeTitle".to_string(), Value::String(q));
            return make("SEARCH_ANIME", entities);
        }
    }

    // Greeting / thanks
    if Regex::new(r"^(hola|buenas|buenos dias|buenas tardes|buenas noches|hey|hello|hi|saludos|que tal)\b").unwrap().is_match(&norm) {
        return make("GREETING", entities);
    }
    if Regex::new(r"\b(gracias|thank you|thanks|te lo agradezco)\b").unwrap().is_match(&norm) {
        return make("THANKS", entities);
    }

    make("UNKNOWN", entities)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_core_spanish_and_english_intents() {
        assert_eq!(parse_intent_regex("hola").intent, "GREETING");
        assert_eq!(parse_intent_regex("ayuda").intent, "HELP");
        assert_eq!(parse_intent_regex("mi catálogo").intent, "VIEW_CATALOG");
        assert_eq!(parse_intent_regex("analiza mi biblioteca").intent, "LIBRARY_STATS");
        assert_eq!(parse_intent_regex("buscar duplicados").intent, "FIND_DUPLICATES");

        let s = parse_intent_regex("busca Frieren");
        assert_eq!(s.intent, "SEARCH_ANIME");
        assert_eq!(s.entities["query"], "frieren");

        let r = parse_intent_regex("le doy un 9 de 10 a Frieren");
        assert_eq!(r.intent, "RATE_ANIME");
        assert_eq!(r.entities["score"], 9.0);
        assert_eq!(r.entities["refIndexOrTitle"], "frieren");

        let st = parse_intent_regex("cambiar estado de Frieren a completado");
        assert_eq!(st.intent, "UPDATE_STATUS");
        assert_eq!(st.entities["status"], "completed");

        let del = parse_intent_regex("elimina Frieren");
        assert_eq!(del.intent, "REMOVE_FROM_LIBRARY");
        assert_eq!(del.entities["refIndexOrTitle"], "frieren");

        let ep = parse_intent_regex("marca el episodio 3 de Naruto como visto");
        assert_eq!(ep.intent, "MARK_EPISODE_WATCHED");
        assert_eq!(ep.entities["episodeNumber"], 3);

        let pref = parse_intent_regex("me gusta el género fantasía");
        assert_eq!(pref.intent, "REMEMBER_PREFERENCE");
        assert_eq!(pref.entities["genre"], "Fantasy");

        let rec = parse_intent_regex("recomiéndame una comedia corta");
        assert_eq!(rec.intent, "RECOMMEND_GENERAL");
        assert_eq!(rec.entities["genre"], "Comedy");
        assert_eq!(rec.entities["durationPreference"], "short");

        let cmp = parse_intent_regex("compara Frieren y Vinland Saga");
        assert_eq!(cmp.intent, "COMPARE_ANIME");
        assert_eq!(cmp.entities["title_1"], "frieren");
        assert_eq!(cmp.entities["title_2"], "vinland saga");

        let rm = parse_intent_regex("remove Boruto from my watching list");
        assert_eq!(rm.intent, "REMOVE_FROM_LIST");
    }
}

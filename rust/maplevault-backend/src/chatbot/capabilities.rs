use serde_json::{json, Value};

use crate::chatbot::{CHATBOT_ALLOWED_ACTIONS, CONFIRMATION_TTL_MS};

fn intent_category(internal_intent: &str) -> &'static str {
    if matches!(
        internal_intent,
        "SEARCH_ANIME"
            | "SHOW_ANIME_INFO"
            | "RECOMMEND_GENERAL"
            | "RECOMMEND_SIMILAR"
            | "COMPARE_ANIME"
            | "WATCH_ORDER"
            | "CONTINUE_RESULTS"
            | "CONTINUE_ACTIVE"
            | "PREVIOUS_ACTIVE_PAGE"
            | "NAVIGATE_ACTIVE_PAGE"
    ) {
        "discover"
    } else if matches!(internal_intent, "REMEMBER_PREFERENCE" | "REMEMBER_DISLIKE") {
        "preferences"
    } else if internal_intent == "HELP" {
        "assistant"
    } else {
        "library"
    }
}

pub fn capability_categories() -> Value {
    json!([
        {
            "id": "discover",
            "label": "Descubrir series",
            "description": "Busqueda, informacion, comparacion y recomendaciones."
        },
        {
            "id": "library",
            "label": "Gestionar biblioteca",
            "description": "Catalogo, estados, calificaciones y acciones protegidas."
        },
        {
            "id": "preferences",
            "label": "Personalizar recomendaciones",
            "description": "Memoria de gustos, rechazos y perfil del usuario."
        },
        {
            "id": "assistant",
            "label": "Asistente",
            "description": "Ayuda y consulta de capacidades disponibles."
        }
    ])
}

pub fn featured_prompts() -> Value {
    json!([
        {
            "id": "search_theme",
            "title": "Buscar por tematica",
            "prompt": "Busca animes sobre hackers, computadoras o terminales",
            "intent": "SEARCH_ANIME"
        },
        {
            "id": "recommend_filters",
            "title": "Recomendacion combinada",
            "prompt": "Recomiendame una comedia romantica corta",
            "intent": "RECOMMEND_GENERAL"
        },
        {
            "id": "recommend_similar",
            "title": "Buscar algo similar",
            "prompt": "Recomiendame una serie como Baki",
            "intent": "RECOMMEND_SIMILAR"
        },
        {
            "id": "view_catalog",
            "title": "Consultar catalogo",
            "prompt": "Muestrame mi catalogo",
            "intent": "VIEW_CATALOG"
        }
    ])
}

struct IntentMeta {
    id: &'static str,
    internal_intent: &'static str,
    description: &'static str,
    example: &'static str,
    entities: &'static [&'static str],
    protected: bool,
}

const INTENTS_META: &[IntentMeta] = &[
    IntentMeta { id: "buscar_serie", internal_intent: "SEARCH_ANIME", description: "Busca series en el catálogo local y, si hace falta, en fuentes online.", example: "busca naruto", entities: &["query", "source?"], protected: false },
    IntentMeta { id: "agregar_serie", internal_intent: "ADD_TO_LIBRARY", description: "Prepara la importación de una serie y requiere confirmación antes de guardarla.", example: "agrega el 2 a pendientes", entities: &["refIndexOrTitle", "status?"], protected: true },
    IntentMeta { id: "ver_info_serie", internal_intent: "SHOW_ANIME_INFO", description: "Muestra datos reales de una serie usando memoria reciente o catálogo local.", example: "info death note", entities: &["refIndexOrTitle"], protected: false },
    IntentMeta { id: "ver_catalogo", internal_intent: "VIEW_CATALOG", description: "Muestra una vista resumida del catálogo local con filtros básicos.", example: "mi catalogo", entities: &["status?", "genre?", "order?"], protected: false },
    IntentMeta { id: "continuar_catalogo", internal_intent: "CONTINUE_CATALOG", description: "Muestra la siguiente página de la última consulta del catálogo.", example: "ver más series", entities: &[], protected: false },
    IntentMeta { id: "continuar_resultados", internal_intent: "CONTINUE_RESULTS", description: "Muestra la siguiente pagina de una busqueda, lista o recomendacion reciente.", example: "ver mas resultados", entities: &[], protected: false },
    IntentMeta { id: "continuar_contexto", internal_intent: "CONTINUE_ACTIVE", description: "Continua la lista, busqueda o recomendacion activa segun el contexto reciente.", example: "mostrame mas series", entities: &[], protected: false },
    IntentMeta { id: "pagina_anterior", internal_intent: "PREVIOUS_ACTIVE_PAGE", description: "Vuelve a la pagina anterior de la lista, busqueda o catalogo activo.", example: "pagina anterior", entities: &[], protected: false },
    IntentMeta { id: "ir_a_pagina", internal_intent: "NAVIGATE_ACTIVE_PAGE", description: "Abre una pagina concreta de la lista, busqueda o catalogo activo.", example: "ir a la pagina 3", entities: &["page"], protected: false },
    IntentMeta { id: "eliminar_serie", internal_intent: "REMOVE_FROM_LIBRARY", description: "Prepara la eliminación de una serie y requiere confirmación.", example: "elimina death note", entities: &["refIndexOrTitle"], protected: true },
    IntentMeta { id: "recomendar_series", internal_intent: "RECOMMEND_GENERAL", description: "Sugiere series usando géneros, tonos, biblioteca local y preferencias recordadas.", example: "quiero algo oscuro sin romance", entities: &["genre?", "studio?", "format?", "durationPreference?", "toneTags?", "dislikedToneTags?"], protected: false },
    IntentMeta { id: "recomendar_similares", internal_intent: "RECOMMEND_SIMILAR", description: "Sugiere series similares a una referencia verificada por géneros y metadatos disponibles.", example: "recomiendame una serie como Baki", entities: &["refIndexOrTitle"], protected: false },
    IntentMeta { id: "comparar_series", internal_intent: "COMPARE_ANIME", description: "Compara dos series por datos disponibles, géneros, episodios, puntaje y sinopsis.", example: "cual es mejor, Fullmetal Alchemist de 2003 o Brotherhood", entities: &["title_1", "title_2"], protected: false },
    IntentMeta { id: "orden_visualizacion", internal_intent: "WATCH_ORDER", description: "Busca un orden de visualización para una saga o franquicia.", example: "en que orden debo ver la saga Fate", entities: &["franchise"], protected: false },
    IntentMeta { id: "actualizar_temporadas", internal_intent: "BATCH_UPDATE_STATUS", description: "Prepara una actualización por lote de temporadas y requiere confirmación.", example: "marca toda la temporada 1 y 2 de Code Geass como vistas", entities: &["refIndexOrTitle", "seasons", "status"], protected: true },
    IntentMeta { id: "actualizar_estado", internal_intent: "UPDATE_STATUS", description: "Cambia el estado de una serie local entre viendo, pendiente, completado, pausado o abandonado.", example: "cambiar estado de Steins Gate a pausado", entities: &["refIndexOrTitle", "status"], protected: true },
    IntentMeta { id: "calificar_serie", internal_intent: "RATE_ANIME", description: "Asigna una calificación personal entre 0 y 10 a una serie local.", example: "le doy un 9 de 10 a Vinland Saga", entities: &["refIndexOrTitle", "score"], protected: true },
    IntentMeta { id: "quitar_de_lista", internal_intent: "REMOVE_FROM_LIST", description: "Quita una serie de la lista personal sin eliminarla del catálogo local.", example: "remove Boruto from my watching list", entities: &["refIndexOrTitle", "list?"], protected: true },
    IntentMeta { id: "limpiar_lista_personal", internal_intent: "CLEAR_USER_LIST", description: "Quita todas las series de la lista personal sin borrar el catálogo local.", example: "borra mi watchlist", entities: &[], protected: true },
    IntentMeta { id: "recordar_preferencia", internal_intent: "REMEMBER_PREFERENCE", description: "Guarda preferencias explícitas para mejorar recomendaciones futuras.", example: "me gusta algo oscuro", entities: &["genre?", "studio?", "format?", "durationPreference?", "toneTags?", "dislikedToneTags?", "refIndexOrTitle?", "animeTitle?"], protected: false },
    IntentMeta { id: "recordar_rechazo", internal_intent: "REMEMBER_DISLIKE", description: "Guarda preferencias que el usuario prefiere evitar en futuras recomendaciones.", example: "no quiero romance", entities: &["genre?", "studio?", "format?", "durationPreference?", "toneTags?", "dislikedToneTags?", "refIndexOrTitle?", "animeTitle?"], protected: false },
    IntentMeta { id: "marcar_episodio_visto", internal_intent: "MARK_EPISODE_WATCHED", description: "Prepara el registro de un episodio visto y requiere confirmacion.", example: "marca el episodio 3 de Naruto como visto", entities: &["refIndexOrTitle", "episodeNumber"], protected: true },
    IntentMeta { id: "siguiente_episodio_pendiente", internal_intent: "NEXT_PENDING_EPISODE", description: "Muestra el siguiente episodio pendiente de las series en progreso.", example: "siguiente capitulo pendiente", entities: &[], protected: false },
    IntentMeta { id: "sincronizar_biblioteca", internal_intent: "SYNC_LIBRARY", description: "Prepara una sincronizacion de metadatos con AniList y requiere confirmacion.", example: "sincroniza mi biblioteca", entities: &[], protected: true },
    IntentMeta { id: "cancelar_sincronizacion", internal_intent: "CANCEL_SYNC", description: "Solicita detener la sincronizacion activa al terminar el elemento actual.", example: "cancela la sincronizacion", entities: &[], protected: false },
    IntentMeta { id: "resumen_sincronizacion", internal_intent: "SYNC_SUMMARY", description: "Muestra progreso, actualizaciones y errores de la sincronizacion actual.", example: "resumen de sincronizacion", entities: &[], protected: false },
    IntentMeta { id: "ayuda", internal_intent: "HELP", description: "Muestra comandos disponibles generados desde capabilities.", example: "ayuda", entities: &[], protected: false },
];

pub fn intents_json() -> Vec<Value> {
    INTENTS_META
        .iter()
        .map(|item| {
            json!({
                "id": item.id,
                "internalIntent": item.internal_intent,
                "category": intent_category(item.internal_intent),
                "description": item.description,
                "example": item.example,
                "entities": item.entities,
                "requiresConfirmation": item.protected
            })
        })
        .collect()
}

pub fn assistant_actions_json() -> Value {
    json!([
        { "type": "add_anime", "description": "Importa una serie verificada y la agrega a la biblioteca local.", "requiresConfirmation": true },
        { "type": "delete_anime", "description": "Elimina una serie de la biblioteca local.", "requiresConfirmation": true },
        { "type": "resolve_duplicates", "description": "Resuelve duplicados detectados para un titulo especifico.", "requiresConfirmation": true },
        { "type": "update_status", "description": "Actualiza el estado de seguimiento en la lista personal.", "requiresConfirmation": true },
        { "type": "update_score", "description": "Actualiza la calificacion personal de una serie.", "requiresConfirmation": true },
        { "type": "remove_from_list", "description": "Quita una serie de la lista personal sin borrarla del catalogo.", "requiresConfirmation": true },
        { "type": "clear_user_list", "description": "Limpia la lista personal sin eliminar el catalogo local.", "requiresConfirmation": true },
        { "type": "mark_watched", "description": "Marca o desmarca un episodio puntual como visto.", "requiresConfirmation": true },
        { "type": "mark_all_watched", "description": "Marca como completadas las series pendientes o en progreso.", "requiresConfirmation": true },
        { "type": "batch_update_status", "description": "Actualiza por lote temporadas resueltas de una serie.", "requiresConfirmation": true },
        { "type": "sync_all", "description": "Sincroniza metadatos de la biblioteca con fuentes externas.", "requiresConfirmation": true }
    ])
}

pub fn capabilities_payload() -> Value {
    let supported_intents: Vec<&str> = INTENTS_META.iter().map(|i| i.internal_intent).collect();
    let examples: Vec<&str> = INTENTS_META.iter().map(|i| i.example).collect();

    json!({
        "assistant": {
            "name": "Maple Assistant",
            "product": "MapleVault",
            "executionMode": "local-first",
            "defaultNlp": "regex",
            "optionalNlp": "Claude Haiku / Gemini Flash (restringido a MapleVault)",
            "personality": "cercano, breve y preciso",
            "dataPolicy": "no inventa datos; usa SQLite local o fuentes externas reales"
        },
        "categories": capability_categories(),
        "intents": intents_json(),
        "supportedIntents": supported_intents,
        "actions": assistant_actions_json(),
        "safetyPolicy": {
            "inputSanitization": true,
            "outputSanitization": true,
            "writeActionsRequireToken": true,
            "actionAllowList": true,
            "persistentSearchContextTtlMinutes": 30,
            "auditTrail": "assistant_prompt_runs and bot_actions.log",
            "tokenTtlSeconds": CONFIRMATION_TTL_MS / 1000,
            "allowedWriteActionsCount": CHATBOT_ALLOWED_ACTIONS.len(),
            "llmDirectSqlAllowed": false,
            "strictDomainOnly": true,
            "llmFreeformReplyAllowed": false,
            "llmExternalEnvAccessAllowed": false
        },
        "examples": examples,
        "featuredPrompts": featured_prompts(),
        "continuousImprovement": [
            "Agregar cada nueva intencion al catalogo INTENTS, al parser, al handler, a capabilities y a tests.",
            "Mantener acciones de escritura detras del flujo de confirmacion con token.",
            "Medir latencia, errores e intenciones desconocidas desde el historial de acciones.",
            "Preferir consultas locales antes de usar red para conservar privacidad y resiliencia.",
            "Usar Claude Haiku o Gemini Flash solo para mapear herramientas de MapleVault sobre datos verificados."
        ],
        "endpoints": {
            "message": "POST /chat/message",
            "executeAction": "POST /chat/execute-action",
            "history": "GET /chat/history",
            "actionHistory": "GET /chat/actions/history",
            "capabilities": "GET /chat/capabilities"
        },
        "providers": [
            { "id": "regex", "label": "Local Regex (Capa 0)", "status": "active", "costTier": "free" },
            { "id": "anthropic_haiku", "label": "Claude Haiku (Tool Calling)", "status": "active", "costTier": "low" },
            { "id": "gemini_flash", "label": "Gemini Flash (Tool Calling)", "status": "active", "costTier": "low" }
        ]
    })
}

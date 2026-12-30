import { parseIntentRegex } from './intentPipeline';
import type { NLPResult } from './types';

export { parseIntentRegex } from './intentPipeline';
export type { NLPResult } from './types';

export const INTENTS = [
  {
    id: 'buscar_serie',
    internalIntent: 'SEARCH_ANIME',
    description: 'Busca series en el catálogo local y, si hace falta, en fuentes online.',
    example: 'busca naruto',
    entities: ['query', 'source?'],
    protected: false
  },
  {
    id: 'agregar_serie',
    internalIntent: 'ADD_TO_LIBRARY',
    description: 'Prepara la importación de una serie y requiere confirmación antes de guardarla.',
    example: 'agrega el 2 a pendientes',
    entities: ['refIndexOrTitle', 'status?'],
    protected: true
  },
  {
    id: 'ver_info_serie',
    internalIntent: 'SHOW_ANIME_INFO',
    description: 'Muestra datos reales de una serie usando memoria reciente o catálogo local.',
    example: 'info death note',
    entities: ['refIndexOrTitle'],
    protected: false
  },
  {
    id: 'ver_catalogo',
    internalIntent: 'VIEW_CATALOG',
    description: 'Muestra una vista resumida del catálogo local con filtros básicos.',
    example: 'mi catalogo',
    entities: ['status?', 'genre?', 'order?'],
    protected: false
  },
  {
    id: 'continuar_catalogo',
    internalIntent: 'CONTINUE_CATALOG',
    description: 'Muestra la siguiente página de la última consulta del catálogo.',
    example: 'ver más series',
    entities: [],
    protected: false
  },
  {
    id: 'continuar_resultados',
    internalIntent: 'CONTINUE_RESULTS',
    description: 'Muestra la siguiente pagina de una busqueda, lista o recomendacion reciente.',
    example: 'ver mas resultados',
    entities: [],
    protected: false
  },
  {
    id: 'continuar_contexto',
    internalIntent: 'CONTINUE_ACTIVE',
    description: 'Continua la lista, busqueda o recomendacion activa segun el contexto reciente.',
    example: 'mostrame mas series',
    entities: [],
    protected: false
  },
  {
    id: 'pagina_anterior',
    internalIntent: 'PREVIOUS_ACTIVE_PAGE',
    description: 'Vuelve a la pagina anterior de la lista, busqueda o catalogo activo.',
    example: 'pagina anterior',
    entities: [],
    protected: false
  },
  {
    id: 'ir_a_pagina',
    internalIntent: 'NAVIGATE_ACTIVE_PAGE',
    description: 'Abre una pagina concreta de la lista, busqueda o catalogo activo.',
    example: 'ir a la pagina 3',
    entities: ['page'],
    protected: false
  },
  {
    id: 'eliminar_serie',
    internalIntent: 'REMOVE_FROM_LIBRARY',
    description: 'Prepara la eliminación de una serie y requiere confirmación.',
    example: 'elimina death note',
    entities: ['refIndexOrTitle'],
    protected: true
  },
  {
    id: 'recomendar_series',
    internalIntent: 'RECOMMEND_GENERAL',
    description: 'Sugiere series usando géneros, tonos, biblioteca local y preferencias recordadas.',
    example: 'quiero algo oscuro sin romance',
    entities: ['genre?', 'studio?', 'format?', 'durationPreference?', 'toneTags?', 'dislikedToneTags?'],
    protected: false
  },
  {
    id: 'recomendar_similares',
    internalIntent: 'RECOMMEND_SIMILAR',
    description: 'Sugiere series similares a una referencia verificada por géneros y metadatos disponibles.',
    example: 'recomiendame una serie como Baki',
    entities: ['refIndexOrTitle'],
    protected: false
  },
  {
    id: 'comparar_series',
    internalIntent: 'COMPARE_ANIME',
    description: 'Compara dos series por datos disponibles, géneros, episodios, puntaje y sinopsis.',
    example: 'cual es mejor, Fullmetal Alchemist de 2003 o Brotherhood',
    entities: ['title_1', 'title_2'],
    protected: false
  },
  {
    id: 'orden_visualizacion',
    internalIntent: 'WATCH_ORDER',
    description: 'Busca un orden de visualización para una saga o franquicia.',
    example: 'en que orden debo ver la saga Fate',
    entities: ['franchise'],
    protected: false
  },
  {
    id: 'actualizar_temporadas',
    internalIntent: 'BATCH_UPDATE_STATUS',
    description: 'Prepara una actualización por lote de temporadas y requiere confirmación.',
    example: 'marca toda la temporada 1 y 2 de Code Geass como vistas',
    entities: ['refIndexOrTitle', 'seasons', 'status'],
    protected: true
  },
  {
    id: 'actualizar_estado',
    internalIntent: 'UPDATE_STATUS',
    description: 'Cambia el estado de una serie local entre viendo, pendiente, completado, pausado o abandonado.',
    example: 'cambiar estado de Steins Gate a pausado',
    entities: ['refIndexOrTitle', 'status'],
    protected: true
  },
  {
    id: 'calificar_serie',
    internalIntent: 'RATE_ANIME',
    description: 'Asigna una calificación personal entre 0 y 10 a una serie local.',
    example: 'le doy un 9 de 10 a Vinland Saga',
    entities: ['refIndexOrTitle', 'score'],
    protected: true
  },
  {
    id: 'quitar_de_lista',
    internalIntent: 'REMOVE_FROM_LIST',
    description: 'Quita una serie de la lista personal sin eliminarla del catálogo local.',
    example: 'remove Boruto from my watching list',
    entities: ['refIndexOrTitle', 'list?'],
    protected: true
  },
  {
    id: 'limpiar_lista_personal',
    internalIntent: 'CLEAR_USER_LIST',
    description: 'Quita todas las series de la lista personal sin borrar el catálogo local.',
    example: 'borra mi watchlist',
    entities: [],
    protected: true
  },
  {
    id: 'recordar_preferencia',
    internalIntent: 'REMEMBER_PREFERENCE',
    description: 'Guarda preferencias explícitas para mejorar recomendaciones futuras.',
    example: 'me gusta algo oscuro',
    entities: ['genre?', 'studio?', 'format?', 'durationPreference?', 'toneTags?', 'dislikedToneTags?', 'refIndexOrTitle?', 'animeTitle?'],
    protected: false
  },
  {
    id: 'recordar_rechazo',
    internalIntent: 'REMEMBER_DISLIKE',
    description: 'Guarda preferencias que el usuario prefiere evitar en futuras recomendaciones.',
    example: 'no quiero romance',
    entities: ['genre?', 'studio?', 'format?', 'durationPreference?', 'toneTags?', 'dislikedToneTags?', 'refIndexOrTitle?', 'animeTitle?'],
    protected: false
  },
  {
    id: 'marcar_episodio_visto',
    internalIntent: 'MARK_EPISODE_WATCHED',
    description: 'Prepara el registro de un episodio visto y requiere confirmacion.',
    example: 'marca el episodio 3 de Naruto como visto',
    entities: ['refIndexOrTitle', 'episodeNumber'],
    protected: true
  },
  {
    id: 'siguiente_episodio_pendiente',
    internalIntent: 'NEXT_PENDING_EPISODE',
    description: 'Muestra el siguiente episodio pendiente de las series en progreso.',
    example: 'siguiente capitulo pendiente',
    entities: [],
    protected: false
  },
  {
    id: 'sincronizar_biblioteca',
    internalIntent: 'SYNC_LIBRARY',
    description: 'Prepara una sincronizacion de metadatos con AniList y requiere confirmacion.',
    example: 'sincroniza mi biblioteca',
    entities: [],
    protected: true
  },
  {
    id: 'cancelar_sincronizacion',
    internalIntent: 'CANCEL_SYNC',
    description: 'Solicita detener la sincronizacion activa al terminar el elemento actual.',
    example: 'cancela la sincronizacion',
    entities: [],
    protected: false
  },
  {
    id: 'resumen_sincronizacion',
    internalIntent: 'SYNC_SUMMARY',
    description: 'Muestra progreso, actualizaciones y errores de la sincronizacion actual.',
    example: 'resumen de sincronizacion',
    entities: [],
    protected: false
  },
  {
    id: 'ayuda',
    internalIntent: 'HELP',
    description: 'Muestra comandos disponibles generados desde capabilities.',
    example: 'ayuda',
    entities: [],
    protected: false
  }
] as const;

export const VALID_INTENTS = [
  'GREETING', 'THANKS', 'HELP', 'SEARCH_PENDING', 'SEARCH_COMPLETED', 'SEARCH_ANIME', 'VIEW_CATALOG', 'CONTINUE_CATALOG', 'CONTINUE_RESULTS', 'CONTINUE_ACTIVE', 'PREVIOUS_ACTIVE_PAGE', 'NAVIGATE_ACTIVE_PAGE',
  'SHOW_ANIME_INFO', 'LIBRARY_STATS', 'SYNC_LIBRARY', 'SYNC_METADATA', 'SYNC_EPISODES', 'CANCEL_SYNC',
  'SYNC_SUMMARY', 'COMPARE_ANIME', 'RECOMMEND_SIMILAR', 'RECOMMEND_GENERAL', 'SHOW_EPISODES',
  'MARK_ALL_WATCHED', 'MARK_EPISODE_WATCHED', 'LAST_WATCHED_EPISODE', 'NEXT_PENDING_EPISODE',
  'SORT_EPISODES_ASC', 'SORT_EPISODES_DESC', 'FILTER_EPISODES_WATCHED', 'FILTER_EPISODES_PENDING',
  'OPEN_EPISODE', 'ADD_TO_LIBRARY', 'REMOVE_FROM_LIBRARY', 'EDIT_ANIME', 'MARK_WATCHING',
  'MARK_COMPLETED', 'MARK_PENDING', 'MARK_DROPPED', 'ADD_FAVORITE', 'REMOVE_FAVORITE',
  'FIND_DUPLICATES', 'SORT_LIBRARY', 'EXPLAIN_SYNOPSIS', 'IS_FINISHED', 'HOW_MANY_EPISODES',
  'WATCH_ORDER', 'LIST_SEASONS', 'HAS_MOVIES_OVAS', 'SEARCH_SIMILAR', 'SEARCH_AVAILABLE_EPISODES',
  'SEARCH_POPULAR', 'REMEMBER_PREFERENCE', 'REMEMBER_DISLIKE', 'RECALL_PREFERENCE',
  'BATCH_UPDATE_STATUS', 'UPDATE_STATUS', 'RATE_ANIME', 'REMOVE_FROM_LIST',
  'EXPLAIN_CONCEPT', 'CLEAR_SEARCH_FILTERS', 'CLEAR_USER_LIST', 'RESET_PROFILE', 'UNSUPPORTED_DOWNLOAD', 'UNKNOWN'
] as const;

export async function parseIntent(message: string): Promise<NLPResult> {
  return parseIntentRegex(message);
}

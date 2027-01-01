import axios from 'axios';

import type {
  ChatActionExecutionResponse,
  ChatActionHistoryItem,
  ChatActionType,
  ChatCapabilities,
  ChatMessage,
  DatabaseBackup,
  AgentSystemOverview,
  MangaItem,
  MangaOnlineChapter,
  MangaOnlinePages,
  MangaOnlineSearchItem,
  MangaOnlineTag,
  MangaLibrarySavePayload,
  MangaSourceOverview,
  SourceCandidatesOverview
} from '../types';

export const API_URL = import.meta.env.VITE_API_URL || 'http://localhost:5000';

const client = axios.create({
  baseURL: API_URL,
  headers: {
    'Content-Type': 'application/json',
  },
});

type DesktopApiConfig = {
  baseUrl?: string;
  token?: string;
};

const desktopApiConfigPromise: Promise<DesktopApiConfig | null> = (
  window as Window & {
    electronAPI?: {
      backend?: {
        getConfig?: () => Promise<DesktopApiConfig>;
      };
    };
  }
).electronAPI?.backend?.getConfig?.()
  .catch(() => null) || Promise.resolve(null);

client.interceptors.request.use(async config => {
  const desktopConfig = await desktopApiConfigPromise;
  if (desktopConfig?.baseUrl) {
    config.baseURL = desktopConfig.baseUrl;
  }
  if (desktopConfig?.token) {
    config.headers.set('X-MapleVault-Token', desktopConfig.token);
  }
  return config;
});

// Lightweight 30s client-side GET cache so tab switches are instant without flashing spinners.
const GET_CACHE_TTL_MS = 30_000;
const GET_CACHE_MAX_ENTRIES = 120;
const getCache = new Map<string, { expiresAt: number; response: any }>();

const ANIME_PREVIEW_MAX_ENTRIES = 500;
const animePreviewCache = new Map<number, any>();

const rememberAnimePreviews = (list: any) => {
  if (!Array.isArray(list)) return;
  for (const item of list) {
    const id = Number(item?.id ?? item?.anime_id);
    if (!Number.isFinite(id) || id <= 0) continue;
    if (animePreviewCache.size >= ANIME_PREVIEW_MAX_ENTRIES) {
      const oldest = animePreviewCache.keys().next().value;
      if (oldest !== undefined) animePreviewCache.delete(oldest);
    }
    const normalized = item.anime_id && !item.id ? { ...item, id } : item;
    animePreviewCache.set(id, normalized);
  }
};

export const getCachedAnimePreview = (id: number) => animePreviewCache.get(id) ?? null;

const shouldCacheGet = (url: string, config?: { responseType?: string; params?: Record<string, any> }) => {
  if (config?.responseType === 'blob' || config?.responseType === 'arraybuffer') return false;
  if (
    url.startsWith('/health') ||
    url.startsWith('/chatbot/history') ||
    url.startsWith('/scraping/jobs') ||
    url.startsWith('/translation') ||
    url.startsWith('/system/') ||
    url.includes('/page-proxy') ||
    url.includes('/download') ||
    url.endsWith('/pages')
  ) {
    return false;
  }
  return true;
};

const cacheKeyFor = (url: string, config?: { params?: Record<string, any> }) => {
  const params = config?.params ? JSON.stringify(Object.entries(config.params).sort(([a], [b]) => a.localeCompare(b))) : '';
  return `${url}?${params}`;
};

export const invalidateApiCache = () => {
  getCache.clear();
};

const rawGet = client.get.bind(client);
const rawPost = client.post.bind(client);
const rawPut = client.put.bind(client);
const rawDelete = client.delete.bind(client);

client.get = ((url: string, config?: any) => {
  if (!shouldCacheGet(url, config)) {
    return rawGet(url, config);
  }
  const key = cacheKeyFor(url, config);
  const hit = getCache.get(key);
  if (hit && hit.expiresAt > Date.now()) {
    return Promise.resolve(hit.response);
  }
  return rawGet(url, config).then(response => {
    if (response.status >= 200 && response.status < 300) {
      if (getCache.size >= GET_CACHE_MAX_ENTRIES) {
        const oldest = getCache.keys().next().value;
        if (oldest !== undefined) getCache.delete(oldest);
      }
      getCache.set(key, { expiresAt: Date.now() + GET_CACHE_TTL_MS, response });
    }
    return response;
  });
}) as typeof client.get;

client.post = ((url: string, data?: any, config?: any) => {
  invalidateApiCache();
  return rawPost(url, data, config);
}) as typeof client.post;

client.put = ((url: string, data?: any, config?: any) => {
  invalidateApiCache();
  return rawPut(url, data, config);
}) as typeof client.put;

client.delete = ((url: string, config?: any) => {
  invalidateApiCache();
  return rawDelete(url, config);
}) as typeof client.delete;

export const api = {
  // Animes (Catálogo)
  getAnimeList: async (filters: {
    q?: string;
    year?: string | number;
    season?: string;
    genre?: string;
    status?: string;
    type?: string;
    score?: string | number;
    sort?: string;
    adult?: string;
    limit?: number;
    offset?: number;
    withTotal?: boolean;
    translateSynopsis?: boolean;
    includeSynopsis?: boolean;
  } = {}) => {
    const response = await client.get('/anime', { params: filters });
    rememberAnimePreviews(Array.isArray(response.data) ? response.data : response.data?.items);
    return response.data;
  },

  getAnimeListPage: async (filters: {
    q?: string;
    year?: string | number;
    season?: string;
    genre?: string;
    status?: string;
    type?: string;
    score?: string | number;
    sort?: string;
    adult?: string;
    limit: number;
    offset: number;
    translateSynopsis?: boolean;
    includeSynopsis?: boolean;
  }) => {
    const response = await client.get('/anime', {
      params: { ...filters, withTotal: true }
    });
    rememberAnimePreviews(response.data?.items);
    return response.data as {
      items: any[];
      total: number;
      limit: number;
      offset: number;
    };
  },

  getDashboardSummary: async () => {
    const response = await client.get('/dashboard/summary');
    rememberAnimePreviews(response.data?.recentAdded);
    rememberAnimePreviews(response.data?.airingList);
    return response.data;
  },

  getSeasonSummary: async () => {
    const response = await client.get('/seasons/summary');
    return response.data;
  },

  getAnimeDetail: async (id: number, options?: { deferTranslation?: boolean }) => {
    const response = await client.get(`/anime/${id}`, {
      params: options?.deferTranslation ? { deferTranslation: '1' } : undefined
    });
    if (response.data?.id) rememberAnimePreviews([response.data]);
    return response.data;
  },

  createAnime: async (animeData: any) => {
    const response = await client.post('/anime', animeData);
    return response.data;
  },

  importAnime: async (animeData: any) => {
    const response = await client.post('/anime/import', animeData);
    return response.data;
  },

  updateAnime: async (id: number, animeData: any) => {
    const response = await client.put(`/anime/${id}`, animeData);
    return response.data;
  },

  deleteAnime: async (id: number) => {
    const response = await client.delete(`/anime/${id}`);
    return response.data;
  },

  getGenres: async () => {
    const response = await client.get('/genres');
    return response.data;
  },

  // Lista de Usuario
  getUserList: async (filters: { status?: string; favorite?: number } = {}) => {
    const response = await client.get('/user-list', { params: filters });
    rememberAnimePreviews(response.data);
    return response.data;
  },

  addToUserList: async (data: {
    anime_id: number;
    watch_status: string;
    favorite?: number;
    user_score?: number;
    episodes_watched?: number;
    notes?: string;
  }) => {
    const response = await client.post('/user-list', data);
    return response.data;
  },

  updateUserList: async (id: number, data: {
    watch_status: string;
    favorite?: number;
    user_score?: number;
    episodes_watched?: number;
    notes?: string;
    completed_at?: string | null;
  }) => {
    const response = await client.put(`/user-list/${id}`, data);
    return response.data;
  },

  removeFromUserList: async (id: number) => {
    const response = await client.delete(`/user-list/${id}`);
    return response.data;
  },

  // Recomendaciones
  getRecommendations: async () => {
    const response = await client.get('/recommendations');
    rememberAnimePreviews(response.data);
    return response.data;
  },

  // Scraping y Búsqueda Externa
  searchExternal: async (q: string) => {
    const response = await client.get('/search', { params: { q } });
    return response.data;
  },

  syncSeason: async (year: number, season: string) => {
    const response = await client.post('/scraping/sync-season', { year, season });
    return response.data;
  },

  syncYears: async (startYear: number) => {
    const response = await client.post('/scraping/sync-years', { startYear });
    return response.data;
  },

  getScrapingLogs: async () => {
    const response = await client.get('/scraping/logs');
    return response.data;
  },

  getScrapingStatus: async () => {
    const response = await client.get('/scraping/status');
    return response.data;
  },

  getScrapingSources: async () => {
    const response = await client.get('/scraping/sources');
    return response.data;
  },

  updateScrapingSource: async (id: number, data: { enabled: boolean; rate_limit: number }) => {
    const response = await client.put(`/scraping/sources/${id}`, data);
    return response.data;
  },

  // Manga: preparado sin scraping activo por defecto
  getMangaListPage: async (filters: {
    q?: string;
    status?: string;
    format?: string;
    source?: string;
    sort?: string;
    limit: number;
    offset: number;
    readStatus?: string;
    favorite?: boolean;
  }) => {
    const response = await client.get('/manga', {
      params: { ...filters, withTotal: true }
    });
    return response.data as {
      rows: MangaItem[];
      total: number;
      limit: number;
      offset: number;
    };
  },

  getMangaDetail: async (id: number): Promise<MangaItem> => {
    const response = await client.get(`/manga/${id}`);
    return response.data;
  },

  getMangaSources: async (): Promise<MangaSourceOverview> => {
    const response = await client.get('/manga/sources');
    return response.data;
  },

  searchMangaOnline: async (q: string, limit = 20, source = 'mangadex', filters?: { genres?: string[]; tags?: string[]; status?: string; page?: number }): Promise<{ results: MangaOnlineSearchItem[]; page: number; hasMore: boolean }> => {
    const response = await client.get('/manga/online/search', { params: {
      q, limit, source,
      genres: filters?.genres?.join(','),
      tags: filters?.tags?.join(','),
      status: filters?.status,
      page: filters?.page
    } });
    return response.data;
  },

  saveMangaToLibrary: async (payload: MangaLibrarySavePayload): Promise<{ saved: boolean; mangaId: number }> => {
    const response = await client.post('/manga/library', payload);
    return response.data;
  },

  updateMangaUserList: async (
    mangaId: number,
    payload: { read_status?: 'reading' | 'plan_to_read' | 'dropped' | 'completed' | 'on_hold'; favorite?: boolean }
  ): Promise<{ message: string }> => {
    const response = await client.put(`/manga/${mangaId}/user-list`, payload);
    return response.data;
  },

  getMangaChapters: async (mangaId: number): Promise<{ chapters: MangaOnlineChapter[]; linkedSources?: import('../types').MangaLinkedSource[] }> => {
    const response = await client.get(`/manga/${mangaId}/chapters`);
    return response.data;
  },

  getMangaSimilarSources: async (mangaId: number): Promise<{ matches: import('../types').MangaSimilarSourceMatch[]; linkedSources: import('../types').MangaLinkedSource[] }> => {
    const response = await client.get(`/manga/${mangaId}/similar-sources`);
    return response.data;
  },

  linkMangaSource: async (
    mangaId: number,
    payload: { source: string; externalId: string; title: string; sourceUrl?: string; makePrimary?: boolean }
  ): Promise<{ linked: boolean; source: string; addedChapters: number; linkedSources: import('../types').MangaLinkedSource[] }> => {
    const response = await client.post(`/manga/${mangaId}/link-source`, payload);
    return response.data;
  },

  setMangaPrimarySource: async (
    mangaId: number,
    source: string
  ): Promise<{ updated: boolean; linkedSources: import('../types').MangaLinkedSource[] }> => {
    const response = await client.put(`/manga/${mangaId}/primary-source`, { source });
    return response.data;
  },

  unlinkMangaSource: async (
    mangaId: number,
    source: string
  ): Promise<{ unlinked: boolean; linkedSources: import('../types').MangaLinkedSource[] }> => {
    const response = await client.delete(`/manga/${mangaId}/link-source/${encodeURIComponent(source)}`);
    return response.data;
  },

  syncMangaChapters: async (
    mangaId: number
  ): Promise<{ synced: Array<{ source: string; chapters: number }>; linkedSources: import('../types').MangaLinkedSource[] }> => {
    const response = await client.post(`/manga/${mangaId}/sync-chapters`);
    return response.data;
  },

  getMangaOnlineRecent: async (limit = 8, source = 'mangadex'): Promise<{ results: MangaOnlineSearchItem[]; supported: boolean }> => {
    const response = await client.get('/manga/online/recent', { params: { limit, source } });
    return response.data;
  },

  getMangaOnlineTags: async (source = 'mangadex'): Promise<{ tags: MangaOnlineTag[]; supported: boolean }> => {
    const response = await client.get('/manga/online/tags', { params: { source } });
    return response.data;
  },

  getMangaOnlineDetails: async (
    mangaId: string,
    source = 'mangadex'
  ): Promise<{ manga: MangaOnlineSearchItem }> => {
    const response = await client.get(`/manga/online/${encodeURIComponent(mangaId)}/details`, {
      params: { source }
    });
    return response.data;
  },

  getMangaOnlineChapters: async (
    mangaId: string,
    languages: Array<'es' | 'en'> = ['es', 'en'],
    source = 'mangadex'
  ): Promise<{ chapters: MangaOnlineChapter[] }> => {
    const response = await client.get(`/manga/online/${encodeURIComponent(mangaId)}/chapters`, {
      params: { languages: languages.join(','), source }
    });
    return response.data;
  },

  getMangaOnlinePages: async (
    chapterId: string,
    quality: 'data' | 'data-saver' = 'data',
    source = 'mangadex'
  ): Promise<MangaOnlinePages> => {
    const response = await client.get(`/manga/online/chapters/${encodeURIComponent(chapterId)}/pages`, {
      params: { quality, source }
    });
    return response.data;
  },

  downloadMangaOnlineChapter: async (
    chapterId: string,
    series: string,
    chapter: string,
    quality: 'data' | 'data-saver' = 'data',
    source = 'mangadex'
  ): Promise<Blob> => {
    const response = await client.get(`/manga/online/chapters/${encodeURIComponent(chapterId)}/download`, {
      params: { quality, series, chapter, source },
      responseType: 'blob'
    });
    return response.data as Blob;
  },

  // Chatbot Maple Assistant
  getChatCapabilities: async (): Promise<ChatCapabilities> => {
    const response = await client.get('/chat/capabilities');
    return response.data;
  },

  sendChatMessage: async (message: string) => {
    const response = await client.post('/chat/message', { message });
    return response.data;
  },

  executeChatAction: async (
    type: ChatActionType,
    data: Record<string, unknown>,
    confirmToken?: string
  ): Promise<ChatActionExecutionResponse> => {
    const response = await client.post('/chat/execute-action', { type, data, confirmToken });
    return response.data;
  },

  getChatHistory: async (): Promise<ChatMessage[]> => {
    const response = await client.get('/chat/history');
    return response.data;
  },

  clearChatHistory: async () => {
    const response = await client.delete('/chat/history');
    return response.data;
  },

  clearBotMemory: async () => {
    const response = await client.delete('/chat/memory');
    return response.data;
  },

  getBotMemoryProfile: async () => {
    const response = await client.get('/chat/memory/profile');
    return response.data;
  },

  generateBotMemoryProfile: async () => {
    const response = await client.post('/chat/memory/profile');
    return response.data;
  },

  getChatActionHistory: async (): Promise<ChatActionHistoryItem[]> => {
    const response = await client.get('/chat/actions/history');
    return response.data;
  },

  // AI Settings (Claude Haiku / Gemini Flash ONLY)
  getAISettings: async (): Promise<{
    provider: 'anthropic_haiku' | 'gemini_flash';
    model: string;
    url: string;
    temperature: number;
    contextLimit: number;
    maxTokens: number;
    enabled: boolean;
    hasApiKey?: boolean;
    apiKeySource?: 'keyring' | 'dpapi' | 'env' | 'memory' | 'none';
    configuredProviders?: Record<string, { hasApiKey: boolean; source: string }>;
  }> => {
    const response = await client.get('/settings/ai');
    return response.data;
  },

  setAISettings: async (settings: {
    provider?: 'anthropic_haiku' | 'gemini_flash';
    model?: string;
    url?: string;
    temperature?: number;
    contextLimit?: number;
    maxTokens?: number;
    enabled?: boolean;
    apiKey?: string;
    clearApiKey?: boolean;
  }) => {
    const response = await client.post('/settings/ai', settings);
    return response.data;
  },

  resetAISettings: async () => {
    const response = await client.delete('/settings/ai');
    return response.data;
  },

  seedAIMemory: async () => {
    const response = await client.post('/settings/ai/seed');
    return response.data;
  },

  testAIConnection: async (data: {
    provider: 'anthropic_haiku' | 'gemini_flash';
    model: string;
    apiKey?: string;
    url?: string;
  }) => {
    const response = await client.post('/settings/ai/test', data);
    return response.data;
  },

  // Ajustes, Importación/Exportación
  getSettings: async () => {
    const response = await client.get('/settings');
    return response.data;
  },

  saveSettings: async (settingsData: {
    theme?: 'violet' | 'ember';
    language?: 'es';
    closeBehavior?: 'ask' | 'minimize' | 'quit';
    translation?: {
      enabled: boolean;
      autoStart: boolean;
      provider: 'libretranslate';
      url: string;
      apiKey?: string;
      timeoutMs: number;
      cacheEnabled: boolean;
      translateSynopsis: boolean;
      translateGenres: boolean;
      translateStatuses: boolean;
    };
  }) => {
    const response = await client.post('/settings', settingsData);
    return response.data;
  },

  saveCloseBehavior: async (closeBehavior: 'ask' | 'minimize' | 'quit') => {
    const response = await client.patch('/settings/window', { closeBehavior });
    return response.data;
  },

  exportData: async () => {
    const response = await client.post('/settings/export');
    return response.data;
  },

  importData: async (importJson: any) => {
    const response = await client.post('/settings/import', importJson);
    return response.data;
  },

  createBackup: async () => {
    const response = await client.post('/settings/backup');
    return response.data;
  },

  listDatabaseBackups: async (): Promise<DatabaseBackup[]> => {
    const response = await client.get('/backup/list');
    return response.data;
  },

  restoreDatabaseBackup: async (backupPath: string) => {
    const response = await client.post('/backup/restore', { backupPath });
    return response.data;
  },

  getAgentSystem: async (): Promise<AgentSystemOverview> => {
    const response = await client.get('/system/agents');
    return response.data;
  },

  getSourceCandidates: async (): Promise<SourceCandidatesOverview> => {
    const response = await client.get('/system/source-candidates');
    return response.data;
  },

  getSystemHealth: async () => {
    const response = await client.get('/system/health');
    return response.data;
  },

  getSystemDiagnostics: async () => {
    const response = await client.get('/system/diagnostics');
    return response.data;
  },

  getTranslationStatus: async () => {
    const response = await client.get('/translation/status');
    return response.data;
  },

  getTranslationInstallStatus: async () => {
    const response = await client.get('/translation/install/status');
    return response.data;
  },

  installLibreTranslate: async () => {
    const response = await client.post('/translation/install');
    return response.data;
  },

  getDuplicatePreview: async () => {
    const response = await client.get('/maintenance/duplicates');
    return response.data;
  },

  // Episodios y Reproductores (AnimeAV1)
  getAnimeEpisodes: async (id: number) => {
    const response = await client.get(`/anime/${id}/episodes`);
    return response.data;
  },

  getEpisodeEmbeds: async (id: number, number: number) => {
    const response = await client.get(`/anime/${id}/episodes/${number}`);
    return response.data;
  },

  getWatchedEpisodes: async (animeId: number): Promise<number[]> => {
    const response = await client.get(`/anime/${animeId}/watched-episodes`);
    return response.data;
  },

  toggleEpisodeWatch: async (animeId: number, episodeNumber: number, watched: boolean) => {
    const response = await client.post(`/anime/${animeId}/episodes/${episodeNumber}/watch`, { watched });
    return response.data;
  },

  // TioAnime - fuente alternativa de episodios
  getTioAnimeEpisodes: async (animeId: number) => {
    const response = await client.get(`/tioanime/${animeId}/episodes`);
    return response.data;
  },

  getTioAnimeServers: async (animeId: number, episodeNumber: number) => {
    const response = await client.get(`/tioanime/${animeId}/episodes/${episodeNumber}/servers`);
    return response.data;
  },

  // Limpiar catálogo
  clearCatalog: async (keepUserList: boolean) => {
    const response = await client.post('/anime/clear', { keepUserList });
    return response.data;
  },

  // Relaciones de anime (precuelas y secuelas)
  getAnimeRelations: async (id: number) => {
    const response = await client.get(`/anime/${id}/relations`);
    return response.data;
  },

  getAniListAnimeById: async (externalId: number) => {
    const response = await client.get(`/anime/external/anilist/${externalId}`);
    return response.data;
  },

  // JKAnime
  getJKAnimeEpisodes: async (id: number) => {
    const response = await client.get(`/jkanime/${id}/episodes`);
    return response.data;
  },

  getJKAnimeServers: async (id: number, episodeNumber: number) => {
    const response = await client.get(`/jkanime/${id}/episodes/${episodeNumber}/servers`);
    return response.data;
  },

  // AnimeFLV
  getAnimeFLVEpisodes: async (id: number) => {
    const response = await client.get(`/animeflv/${id}/episodes`);
    return response.data;
  },

  getAnimeFLVServers: async (id: number, episodeNumber: number) => {
    const response = await client.get(`/animeflv/${id}/episodes/${episodeNumber}/servers`);
    return response.data;
  },

  getExternalEpisodeSources: async () => {
    const response = await client.get('/episode-sources');
    return response.data;
  },

  getExternalSourceEpisodes: async (providerId: string, animeId: number) => {
    const response = await client.get(`/episode-sources/${providerId}/anime/${animeId}/episodes`);
    return response.data;
  },

  getExternalSourceServers: async (providerId: string, animeId: number, episodeNumber: number) => {
    const response = await client.get(
      `/episode-sources/${providerId}/anime/${animeId}/episodes/${episodeNumber}/servers`
    );
    return response.data;
  },
};


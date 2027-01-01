import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  ArrowUpDown,
  BookOpen,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Database,
  Download,
  ExternalLink,
  Link2,
  Loader2,
  Plus,
  RefreshCw,
  Search,
  ShieldCheck,
  Star,
  Unlink,
  X
} from 'lucide-react';
import { MangaReader } from '../components/manga/MangaReader';
import { MangaGenrePanel } from '../components/manga/MangaGenrePanel';
import { ChapterListItem } from '../components/manga/ChapterListItem';
import { Modal } from '../components/ui/Modal';
import { api } from '../services/api';
import type {
  MangaItem,
  MangaLinkedSource,
  MangaOnlineChapter,
  MangaOnlinePages,
  MangaOnlineProvider,
  MangaOnlineSearchItem,
  MangaOnlineTag,
  MangaSimilarSourceMatch,
  MangaSourceOverview
} from '../types';

const PAGE_SIZE = 30;
const CHAPTERS_PER_PAGE = 48;
const MAX_BATCH_DOWNLOADS = 20;
const BATCH_COOLDOWN_MS = 600;

const DEFAULT_MANGA_PROVIDER: MangaOnlineProvider = {
  id: 'mangadex',
  label: 'MangaDex',
  baseUrl: 'https://api.mangadex.org',
  languages: ['es', 'en'],
  status: 'active',
  enabled: true,
  notes: 'Proveedor principal mediante API pública.'
};

const SOURCE_LABELS: Record<string, string> = {
  mangadex: 'MangaDex',
  zonatmo: 'ZonaTMO',
  shademanga: 'ShadeManga'
};

const SOURCE_BADGE_CLASSES: Record<string, string> = {
  mangadex: 'border-orange-500/30 bg-orange-500/15 text-orange-300',
  zonatmo: 'border-sky-500/30 bg-sky-500/15 text-sky-300',
  shademanga: 'border-violet-500/30 bg-violet-500/15 text-violet-300'
};

const getSourceLabel = (source?: string | null) => {
  if (!source) return 'Local';
  return SOURCE_LABELS[source.toLowerCase()] || source;
};

const getSourceBadgeClass = (source?: string | null) => {
  if (!source) return 'border-slate-600 bg-slate-800 text-slate-300';
  return SOURCE_BADGE_CLASSES[source.toLowerCase()] || 'border-slate-600 bg-slate-800 text-slate-300';
};

interface MangaProps {
  refreshTrigger?: number;
}

type OfflineChapter = { key: string; label: string; pages: number };

const findOfflineChapter = (chapter: MangaOnlineChapter, chapters: OfflineChapter[]) => {
  const number = chapter.number === undefined || chapter.number === null ? '' : String(chapter.number).trim();
  if (number) {
    const escaped = number.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    const pattern = new RegExp(`capitulo\\s+${escaped}(?:$|\\s|[-(])`, 'i');
    const match = chapters.find(item => pattern.test(item.label));
    if (match) return match;
  }
  const idPrefix = chapter.id.slice(0, 8).toLowerCase();
  return chapters.find(item => item.label.toLowerCase().includes(idPrefix));
};

/**
 * Orden global real de capítulos ANTES de paginar.
 * Los capítulos sin número (S/N) siempre van al final tanto en ascendente como en descendente,
 * de modo que en orden descendente el último capítulo real SIEMPRE aparece en primera posición.
 */
const sortChaptersGlobally = (list: MangaOnlineChapter[], order: 'asc' | 'desc') => {
  return [...list].sort((a, b) => {
    const aHas = a.number !== undefined && a.number !== null && Number.isFinite(Number(a.number));
    const bHas = b.number !== undefined && b.number !== null && Number.isFinite(Number(b.number));
    if (aHas && !bHas) return -1;
    if (!aHas && bHas) return 1;
    if (aHas && bHas) {
      const diff = Number(a.number) - Number(b.number);
      if (diff !== 0) return order === 'desc' ? -diff : diff;
    }
    if (a.language !== b.language) return a.language === 'es' ? -1 : 1;
    return String(a.id).localeCompare(String(b.id));
  });
};

export const Manga: React.FC<MangaProps> = ({ refreshTrigger = 0 }) => {
  const [manga, setManga] = useState<MangaItem[]>([]);
  const [sources, setSources] = useState<MangaSourceOverview | null>(null);
  const [query, setQuery] = useState('');
  const [submittedQuery, setSubmittedQuery] = useState('');
  const [loading, setLoading] = useState(true);
  const [total, setTotal] = useState(0);
  const [mode, setMode] = useState<'local' | 'online'>('local');
  const [onlineResults, setOnlineResults] = useState<MangaOnlineSearchItem[]>([]);
  const [onlineLoading, setOnlineLoading] = useState(false);
  const [selectedOnline, setSelectedOnline] = useState<MangaOnlineSearchItem | null>(null);
  const [selectedLocal, setSelectedLocal] = useState<MangaItem | null>(null);
  const [localChapters, setLocalChapters] = useState<MangaOnlineChapter[]>([]);
  const [linkedSources, setLinkedSources] = useState<MangaLinkedSource[]>([]);
  const [expandedSources, setExpandedSources] = useState<Set<string>>(new Set());
  const [similarMatches, setSimilarMatches] = useState<MangaSimilarSourceMatch[]>([]);
  const [similarLoading, setSimilarLoading] = useState(false);
  const [similarChecked, setSimilarChecked] = useState(false);
  const [linkingKey, setLinkingKey] = useState('');
  const [syncingChapters, setSyncingChapters] = useState(false);
  const [offlineChapters, setOfflineChapters] = useState<OfflineChapter[]>([]);
  const [detailOpen, setDetailOpen] = useState(false);
  const [detailLoading, setDetailLoading] = useState(false);
  const [chapterError, setChapterError] = useState('');
  const [recentResults, setRecentResults] = useState<MangaOnlineSearchItem[]>([]);
  const [recentLoading, setRecentLoading] = useState(false);
  const [tags, setTags] = useState<MangaOnlineTag[]>([]);
  const [selectedGenres, setSelectedGenres] = useState<string[]>([]);
  const [selectedTags, setSelectedTags] = useState<string[]>([]);
  const [statusFilter, setStatusFilter] = useState('');
  const [chapters, setChapters] = useState<MangaOnlineChapter[]>([]);
  const [chaptersLoading, setChaptersLoading] = useState(false);
  const [chapterSort, setChapterSort] = useState<'asc' | 'desc'>('desc');
  const [onlineChapterPage, setOnlineChapterPage] = useState(0);
  const [sourceChapterPages, setSourceChapterPages] = useState<Record<string, number>>({});
  const [reader, setReader] = useState<MangaOnlinePages | null>(null);
  const [readerChapter, setReaderChapter] = useState<MangaOnlineChapter | null>(null);
  const [readerProviderId, setReaderProviderId] = useState('mangadex');
  const [readerSeriesTitle, setReaderSeriesTitle] = useState('');
  const [offlineReaderKey, setOfflineReaderKey] = useState('');
  const [offlineReaderSeries, setOfflineReaderSeries] = useState('');
  const [readerLoading, setReaderLoading] = useState(false);
  const [downloadingChapters, setDownloadingChapters] = useState<Set<string>>(new Set());
  const [selectedBatchKeys, setSelectedBatchKeys] = useState<Set<string>>(new Set());
  const [batchProgress, setBatchProgress] = useState<{
    active: boolean;
    done: number;
    total: number;
    failed: number;
    currentLabel: string;
  } | null>(null);
  const batchCancelRef = useRef(false);
  const [selectedProviderId, setSelectedProviderId] = useState('mangadex');
  const [localSourceFilter, setLocalSourceFilter] = useState('');
  const [onlinePage, setOnlinePage] = useState(0);
  const [onlineHasMore, setOnlineHasMore] = useState(false);
  const [saveLoading, setSaveLoading] = useState(false);
  const [saveMessage, setSaveMessage] = useState('');
  const [libraryFilter, setLibraryFilter] = useState<'all' | 'reading' | 'plan_to_read' | 'dropped' | 'favorite'>('all');
  const [libraryFolderMessage, setLibraryFolderMessage] = useState('');
  const [statusUpdating, setStatusUpdating] = useState(false);

  const loadManga = useCallback(async () => {
    setLoading(true);
    try {
      const data = await api.getMangaListPage({
        q: submittedQuery || undefined,
        source: localSourceFilter || undefined,
        limit: PAGE_SIZE,
        offset: 0,
        readStatus: ['reading', 'plan_to_read', 'dropped'].includes(libraryFilter) ? libraryFilter : undefined,
        favorite: libraryFilter === 'favorite' ? true : undefined
      });
      setManga(data.rows || []);
      setTotal(Number(data.total) || 0);
    } catch (error) {
      console.error('Error al cargar manga:', error);
      setManga([]);
      setTotal(0);
    } finally {
      setLoading(false);
    }
  }, [submittedQuery, libraryFilter, localSourceFilter]);

  useEffect(() => {
    loadManga();
  }, [loadManga, refreshTrigger]);

  const refreshOfflineChapters = useCallback(async (seriesTitle: string) => {
    const offlineApi = (window as any).electronAPI?.manga;
    if (!offlineApi?.listOfflineChapters || !seriesTitle) return;
    try {
      const result = await offlineApi.listOfflineChapters({ series: seriesTitle });
      setOfflineChapters(result?.chapters || []);
    } catch {
      // Ignore offline refresh errors silently
    }
  }, []);

  const handleOpenMangaLibraryFolder = async () => {
    const result = await (window as any).electronAPI?.manga?.openFolder?.();
    setLibraryFolderMessage(result?.error ? `No se pudo abrir la carpeta: ${result.error}` : 'Carpeta de mangas descargados abierta.');
    window.setTimeout(() => setLibraryFolderMessage(''), 5000);
  };

  useEffect(() => {
    let mounted = true;
    api.getMangaSources()
      .then(data => {
        if (mounted) setSources(data);
      })
      .catch(error => {
        console.error('Error al cargar fuentes de manga:', error);
      });

    return () => {
      mounted = false;
    };
  }, []);

  const onlineProviders = useMemo(
    () => sources?.providers?.length ? sources.providers : [DEFAULT_MANGA_PROVIDER],
    [sources]
  );

  const selectedProvider = useMemo(
    () => onlineProviders.find(provider => provider.id === selectedProviderId) || DEFAULT_MANGA_PROVIDER,
    [onlineProviders, selectedProviderId]
  );

  const loadOnlineContext = useCallback(async () => {
    if (!selectedProvider.enabled) return;
    setRecentLoading(true);
    const [recentResult, tagResult] = await Promise.allSettled([
      api.getMangaOnlineRecent(8, selectedProvider.id),
      api.getMangaOnlineTags(selectedProvider.id)
    ]);
    setRecentResults(recentResult.status === 'fulfilled' ? recentResult.value.results || [] : []);
    setTags(tagResult.status === 'fulfilled' ? tagResult.value.tags || [] : []);
    setRecentLoading(false);
  }, [selectedProvider]);

  const genreTags = useMemo(() => tags.filter(tag => tag.group === 'genre'), [tags]);
  const topicTags = useMemo(() => tags.filter(tag => tag.group !== 'genre'), [tags]);

  const sortedOnlineChapters = useMemo(
    () => sortChaptersGlobally(chapters, chapterSort),
    [chapters, chapterSort]
  );

  const onlineChapterTotalPages = Math.max(1, Math.ceil(sortedOnlineChapters.length / CHAPTERS_PER_PAGE));
  const pagedOnlineChapters = useMemo(() => {
    const start = onlineChapterPage * CHAPTERS_PER_PAGE;
    return sortedOnlineChapters.slice(start, start + CHAPTERS_PER_PAGE);
  }, [sortedOnlineChapters, onlineChapterPage]);

  const groupedLocalSources = useMemo(() => {
    const map = new Map<string, MangaOnlineChapter[]>();
    for (const ch of localChapters) {
      const src = ch.source || selectedLocal?.source || 'mangadex';
      if (!map.has(src)) map.set(src, []);
      map.get(src)!.push(ch);
    }

    const ordered: Array<{ meta: MangaLinkedSource; chapters: MangaOnlineChapter[] }> = [];
    const seen = new Set<string>();
    for (const link of linkedSources) {
      seen.add(link.source);
      const list = sortChaptersGlobally(map.get(link.source) || [], chapterSort);
      ordered.push({ meta: link, chapters: list });
    }
    for (const [src, list] of map.entries()) {
      if (seen.has(src)) continue;
      ordered.push({
        meta: {
          source: src,
          label: getSourceLabel(src),
          externalId: String(selectedLocal?.external_id || ''),
          title: selectedLocal?.title || '',
          isPrimary: ordered.length === 0,
          chapterCount: list.length
        },
        chapters: sortChaptersGlobally(list, chapterSort)
      });
    }
    return ordered;
  }, [linkedSources, localChapters, selectedLocal, chapterSort]);

  const activeOnlineProviderCount = useMemo(
    () => onlineProviders.filter(provider => provider.enabled).length,
    [onlineProviders]
  );

  const toggleChapterSort = () => {
    setChapterSort(prev => (prev === 'asc' ? 'desc' : 'asc'));
    setOnlineChapterPage(0);
    setSourceChapterPages({});
  };

  const runOnlineSearch = async (page: number) => {
    const value = query.trim();
    if ((!value && !selectedGenres.length && !selectedTags.length && !statusFilter) || !selectedProvider.enabled) return;
    setOnlineLoading(true);
    setOnlinePage(page);
    setSelectedOnline(null);
    setSelectedLocal(null);
    setChapters([]);
    try {
      const data = await api.searchMangaOnline(value, 20, selectedProvider.id, {
        genres: selectedGenres,
        tags: selectedTags,
        status: statusFilter || undefined,
        page
      });
      setOnlineResults(data.results || []);
      setOnlineHasMore(Boolean(data.hasMore));
    } catch (error) {
      console.error('Error al buscar manga en línea:', error);
      setOnlineResults([]);
      setOnlineHasMore(false);
    } finally {
      setOnlineLoading(false);
    }
  };

  const handleSubmit = (event: React.FormEvent) => {
    event.preventDefault();
    const value = query.trim();
    if (mode === 'local') {
      setSubmittedQuery(value);
      return;
    }

    if (!value && !selectedGenres.length && !selectedTags.length && !statusFilter) return;
    void runOnlineSearch(0);
  };

  const handleProviderChange = (providerId: string) => {
    setSelectedProviderId(providerId);
    setOnlineResults([]);
    setSelectedOnline(null);
    setChapters([]);
    setReader(null);
    setReaderChapter(null);
    setDetailOpen(false);
    setSelectedGenres([]);
    setSelectedTags([]);
    setStatusFilter('');
    setOnlinePage(0);
    setOnlineHasMore(false);
    setOnlineChapterPage(0);
    setSelectedBatchKeys(new Set());
  };

  useEffect(() => {
    if (mode === 'online') void loadOnlineContext();
  }, [mode, loadOnlineContext]);

  const handleSelectOnline = async (item: MangaOnlineSearchItem) => {
    setSelectedOnline(item);
    setSelectedLocal(null);
    setDetailOpen(true);
    setDetailLoading(true);
    setReader(null);
    setChaptersLoading(true);
    setOnlineChapterPage(0);
    setSelectedBatchKeys(new Set());
    setSaveMessage('');
    const providerId = selectedProvider.id;
    const offlineApi = (window as any).electronAPI?.manga;
    const [detailsResult, chaptersResult, offlineResult] = await Promise.allSettled([
      api.getMangaOnlineDetails(item.id, providerId),
      api.getMangaOnlineChapters(item.id, ['es', 'en'], providerId),
      offlineApi?.listOfflineChapters ? offlineApi.listOfflineChapters({ series: item.title }) : Promise.resolve(null)
    ]);

    if (detailsResult.status === 'fulfilled') {
      setSelectedOnline(current => current?.id === item.id
        ? { ...item, ...detailsResult.value.manga }
        : current);
    } else {
      console.error('Error al cargar la ficha de manga:', detailsResult.reason);
    }
    if (chaptersResult.status === 'fulfilled') {
      setChapters(chaptersResult.value.chapters || []);
    } else {
      console.error('Error al cargar capítulos de manga:', chaptersResult.reason);
      setChapters([]);
    }
    setOfflineChapters(offlineResult.status === 'fulfilled' ? offlineResult.value?.chapters || [] : []);
    setChaptersLoading(false);
    setDetailLoading(false);
  };

  const handleSelectLocal = async (item: MangaItem) => {
    setSelectedLocal(item);
    setSelectedOnline(null);
    setDetailOpen(true);
    setDetailLoading(true);
    setSimilarMatches([]);
    setSimilarChecked(false);
    setSourceChapterPages({});
    setSelectedBatchKeys(new Set());
    const offlineApi = (window as any).electronAPI?.manga;
    const [detailResult, chaptersResult, offlineResult] = await Promise.allSettled([
      api.getMangaDetail(item.id),
      api.getMangaChapters(item.id),
      offlineApi?.listOfflineChapters ? offlineApi.listOfflineChapters({ series: item.title }) : Promise.resolve(null)
    ]);
    if (detailResult.status === 'fulfilled') {
      setSelectedLocal(detailResult.value);
    }
    if (chaptersResult.status === 'fulfilled') {
      setLocalChapters(chaptersResult.value.chapters || []);
      const links = chaptersResult.value.linkedSources || (detailResult.status === 'fulfilled' ? detailResult.value.linkedSources : undefined) || [];
      setLinkedSources(links);
      const primary = links.find(l => l.isPrimary) || links[0];
      if (primary) {
        setExpandedSources(new Set([primary.source]));
      } else if (item.source) {
        setExpandedSources(new Set([item.source]));
      }
    }
    setOfflineChapters(offlineResult.status === 'fulfilled' ? offlineResult.value?.chapters || [] : []);
    setDetailLoading(false);
  };

  const handleFindSimilarSources = async () => {
    if (!selectedLocal || similarLoading) return;
    setSimilarLoading(true);
    try {
      const data = await api.getMangaSimilarSources(selectedLocal.id);
      setSimilarMatches(data.matches || []);
      if (data.linkedSources) setLinkedSources(data.linkedSources);
      setSimilarChecked(true);
    } catch (error) {
      console.error('Error al buscar series similares:', error);
      setSimilarMatches([]);
      setSimilarChecked(true);
    } finally {
      setSimilarLoading(false);
    }
  };

  const handleLinkSource = async (match: MangaSimilarSourceMatch, makePrimary = false) => {
    if (!selectedLocal || linkingKey) return;
    const key = `${match.source}:${match.externalId}`;
    setLinkingKey(key);
    try {
      const res = await api.linkMangaSource(selectedLocal.id, {
        source: match.source,
        externalId: match.externalId,
        title: match.title,
        sourceUrl: match.sourceUrl,
        makePrimary
      });
      setLinkedSources(res.linkedSources || []);
      setSimilarMatches(prev => prev.filter(m => m.source !== match.source));
      const chData = await api.getMangaChapters(selectedLocal.id);
      setLocalChapters(chData.chapters || []);
      setExpandedSources(prev => new Set([...prev, match.source]));
      if (makePrimary) {
        setSelectedLocal(curr => curr ? { ...curr, source: match.source, external_id: match.externalId, official_url: match.sourceUrl } : curr);
      }
      void loadManga();
    } catch (error) {
      console.error('Error al vincular fuente:', error);
    } finally {
      setLinkingKey('');
    }
  };

  const handleMakePrimarySource = async (source: string) => {
    if (!selectedLocal) return;
    try {
      const res = await api.setMangaPrimarySource(selectedLocal.id, source);
      setLinkedSources(res.linkedSources || []);
      const detail = await api.getMangaDetail(selectedLocal.id);
      setSelectedLocal(detail);
      void loadManga();
    } catch (error) {
      console.error('Error al priorizar fuente:', error);
    }
  };

  const handleUnlinkSource = async (source: string) => {
    if (!selectedLocal) return;
    try {
      const res = await api.unlinkMangaSource(selectedLocal.id, source);
      setLinkedSources(res.linkedSources || []);
      const chData = await api.getMangaChapters(selectedLocal.id);
      setLocalChapters(chData.chapters || []);
      setExpandedSources(prev => {
        const next = new Set(prev);
        next.delete(source);
        return next;
      });
      void loadManga();
    } catch (error) {
      console.error('Error al desvincular fuente:', error);
    }
  };

  const handleSyncAllChapters = async () => {
    if (!selectedLocal || syncingChapters) return;
    setSyncingChapters(true);
    try {
      const res = await api.syncMangaChapters(selectedLocal.id);
      if (res.linkedSources) setLinkedSources(res.linkedSources);
      const chData = await api.getMangaChapters(selectedLocal.id);
      setLocalChapters(chData.chapters || []);
      void loadManga();
    } catch (error) {
      console.error('Error al sincronizar capítulos:', error);
    } finally {
      setSyncingChapters(false);
    }
  };

  const handleUpdateMangaStatus = async (payload: { read_status?: 'reading' | 'plan_to_read' | 'dropped'; favorite?: boolean }) => {
    if (!selectedLocal) return;
    setStatusUpdating(true);
    try {
      await api.updateMangaUserList(selectedLocal.id, payload);
      setSelectedLocal(current => current ? {
        ...current,
        ...(payload.read_status !== undefined ? { read_status: payload.read_status } : {}),
        ...(payload.favorite !== undefined ? { favorite: payload.favorite ? 1 : 0 } : {})
      } : current);
      void loadManga();
    } catch (error) {
      console.error('Error al actualizar el estado de la serie:', error);
    } finally {
      setStatusUpdating(false);
    }
  };

  const handleAddToLibrary = async () => {
    if (!selectedOnline) return;
    setSaveLoading(true);
    setSaveMessage('');
    try {
      await api.saveMangaToLibrary({
        source: selectedProvider.id,
        externalId: selectedOnline.id,
        title: selectedOnline.title,
        titleRomaji: selectedOnline.titleRomaji,
        titleEnglish: selectedOnline.titleEnglish,
        synopsis: selectedOnline.synopsis,
        year: selectedOnline.year,
        status: selectedOnline.status,
        coverUrl: selectedOnline.coverUrl,
        sourceUrl: selectedOnline.sourceUrl,
        genres: selectedOnline.tags,
        chapters
      });
      setSaveMessage(`Agregado a la biblioteca local (${selectedProvider.label}).`);
      void loadManga();
    } catch (error) {
      console.error('Error al guardar manga local:', error);
      setSaveMessage('No se pudo guardar la obra localmente.');
    } finally {
      setSaveLoading(false);
    }
  };

  const handleOpenAnyChapter = async (chapter: MangaOnlineChapter, seriesTitle: string, providerId: string) => {
    const offlineApi = (window as any).electronAPI?.manga;
    const offlineChapter = findOfflineChapter(chapter, offlineChapters);

    setReaderLoading(true);
    setChapterError('');
    setReaderChapter(chapter);
    setReaderProviderId(providerId);
    setReaderSeriesTitle(seriesTitle);
    setDetailOpen(false);

    if (offlineChapter && offlineApi?.readChapter) {
      setOfflineReaderKey(offlineChapter.key);
      setOfflineReaderSeries(seriesTitle);
      try {
        const result = await offlineApi.readChapter({
          series: seriesTitle,
          chapter: offlineChapter.key,
          offset: 0,
          limit: 1
        });
        if (!result?.pages?.length) throw new Error('Capítulo offline vacío.');
        setReader({ chapterId: chapter.id, quality: 'data', pages: result.pages, totalPages: result.total });
      } catch (error) {
        console.error('Error al abrir capítulo offline:', error);
        setReader(null);
        setReaderChapter(null);
        setOfflineReaderKey('');
        setOfflineReaderSeries('');
        setChapterError('No se pudo leer el capítulo descargado.');
      } finally {
        setReaderLoading(false);
      }
      return;
    }

    setOfflineReaderKey('');
    setOfflineReaderSeries('');
    try {
      // Siempre calidad máxima ('data') por defecto; el backend hace fallback a 'data-saver' solo si no existe 'data'.
      setReader(await api.getMangaOnlinePages(chapter.id, 'data', providerId));
    } catch (error) {
      console.error('Error al abrir capítulo de manga:', error);
      setReader(null);
      setReaderChapter(null);
      setChapterError('No se pudo abrir este capítulo. La fuente puede estar temporalmente ocupada. Intenta nuevamente.');
    } finally {
      setReaderLoading(false);
    }
  };

  const clearDetail = () => {
    setDetailOpen(false);
    setSelectedOnline(null);
    setChapters([]);
    setReader(null);
    setReaderChapter(null);
    setOfflineReaderKey('');
    setOfflineReaderSeries('');
    setChapterError('');
    setSelectedLocal(null);
    setLocalChapters([]);
    setLinkedSources([]);
    setSimilarMatches([]);
    setSimilarChecked(false);
    setOfflineChapters([]);
    setSelectedBatchKeys(new Set());
  };

  const handleDownloadChapter = async (
    chapter: MangaOnlineChapter,
    seriesTitle: string,
    providerId: string
  ): Promise<boolean> => {
    if (!seriesTitle || downloadingChapters.has(chapter.id)) return false;
    setDownloadingChapters(prev => new Set(prev).add(chapter.id));
    try {
      const chLabel = String(chapter.number ?? chapter.id.slice(0, 8));
      const fileName = `${seriesTitle} - Capitulo ${chLabel}.zip`;
      const desktopMangaApi = (window as any).electronAPI?.manga;
      // Prefer native Rust direct-to-disk download (zero multi-MB JSON IPC freeze on Tauri)
      if (desktopMangaApi?.downloadChapterOffline) {
        const result = await desktopMangaApi.downloadChapterOffline({
          chapterId: chapter.id,
          source: providerId,
          quality: 'data',
          series: seriesTitle,
          chapter: chLabel
        });
        if (result?.saved) {
          await refreshOfflineChapters(seriesTitle);
          return true;
        }
        if (result?.error) {
          console.warn('Descarga nativa falló, intentando fallback:', result.error);
        }
      }
      const blob = await api.downloadMangaOnlineChapter(
        chapter.id,
        seriesTitle,
        chLabel,
        'data',
        providerId
      );
      if (desktopMangaApi?.saveArchive) {
        const result = await desktopMangaApi.saveArchive({
          series: seriesTitle,
          fileName,
          data: new Uint8Array(await blob.arrayBuffer())
        });
        if (result?.saved) {
          await refreshOfflineChapters(seriesTitle);
          return true;
        }
      }
      const url = URL.createObjectURL(blob);
      const anchor = document.createElement('a');
      anchor.href = url;
      anchor.download = fileName;
      anchor.click();
      URL.revokeObjectURL(url);
      return true;
    } catch (error) {
      console.error('Error al descargar capítulo de manga:', error);
      return false;
    } finally {
      setDownloadingChapters(prev => {
        const next = new Set(prev);
        next.delete(chapter.id);
        return next;
      });
    }
  };

  const batchKeyFor = (chapter: MangaOnlineChapter, providerId: string) => `${providerId}::${chapter.id}`;

  const toggleBatchSelection = (key: string) => {
    setSelectedBatchKeys(prev => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else if (next.size < MAX_BATCH_DOWNLOADS) next.add(key);
      return next;
    });
  };

  const selectBatchFromList = (list: MangaOnlineChapter[], providerId: string, onlyPending: boolean) => {
    setSelectedBatchKeys(prev => {
      const next = new Set(prev);
      for (const ch of list) {
        if (next.size >= MAX_BATCH_DOWNLOADS) break;
        if (onlyPending && findOfflineChapter(ch, offlineChapters)) continue;
        next.add(batchKeyFor(ch, ch.source || providerId));
      }
      return next;
    });
  };

  /**
   * Descarga por lote con límites seguros: máximo 20 capítulos, estrictamente secuencial
   * (1 a la vez) y pausa de 600ms entre capítulos para evitar saturar o ser bloqueado por la fuente.
   */
  const runBatchDownload = async (pool: MangaOnlineChapter[], seriesTitle: string, fallbackProvider: string) => {
    if (!seriesTitle || batchProgress?.active) return;
    const queue = pool
      .filter(ch => selectedBatchKeys.has(batchKeyFor(ch, ch.source || fallbackProvider)))
      .slice(0, MAX_BATCH_DOWNLOADS);
    if (!queue.length) return;

    batchCancelRef.current = false;
    let done = 0;
    let failed = 0;
    setBatchProgress({ active: true, done: 0, total: queue.length, failed: 0, currentLabel: '' });

    for (let i = 0; i < queue.length; i++) {
      if (batchCancelRef.current) break;
      const ch = queue[i];
      const prov = ch.source || fallbackProvider;
      setBatchProgress({
        active: true,
        done,
        total: queue.length,
        failed,
        currentLabel: `Cap. ${ch.number ?? 'S/N'} (${getSourceLabel(prov)})`
      });
      const ok = await handleDownloadChapter(ch, seriesTitle, prov);
      if (ok) done++;
      else failed++;
      setBatchProgress({
        active: true,
        done,
        total: queue.length,
        failed,
        currentLabel: `Cap. ${ch.number ?? 'S/N'}`
      });
      if (i < queue.length - 1 && !batchCancelRef.current) {
        await new Promise(resolve => window.setTimeout(resolve, BATCH_COOLDOWN_MS));
      }
    }

    setSelectedBatchKeys(new Set());
    setBatchProgress({ active: false, done, total: queue.length, failed, currentLabel: '' });
    window.setTimeout(() => setBatchProgress(curr => (curr && !curr.active ? null : curr)), 6000);
  };

  const loadOfflinePage = useCallback(async (index: number) => {
    const apiOffline = (window as any).electronAPI?.manga;
    if (!apiOffline?.readChapter || !offlineReaderSeries || !offlineReaderKey) return null;
    const result = await apiOffline.readChapter({
      series: offlineReaderSeries,
      chapter: offlineReaderKey,
      offset: index,
      limit: 1
    });
    return result?.pages?.[0] || null;
  }, [offlineReaderKey, offlineReaderSeries]);

  const loadOfflinePagesBatch = useCallback(async (offset: number, limit: number) => {
    const apiOffline = (window as any).electronAPI?.manga;
    if (!apiOffline?.readChapter || !offlineReaderSeries || !offlineReaderKey) return [];
    const result = await apiOffline.readChapter({
      series: offlineReaderSeries,
      chapter: offlineReaderKey,
      offset,
      limit
    });
    return Array.isArray(result?.pages) ? result.pages : [];
  }, [offlineReaderKey, offlineReaderSeries]);

  const toggleSourceAccordion = (source: string) => {
    setExpandedSources(prev => {
      const next = new Set(prev);
      if (next.has(source)) next.delete(source);
      else next.add(source);
      return next;
    });
  };

  const renderChapterPager = (
    currentPage: number,
    totalItems: number,
    onChange: (page: number) => void,
    orderedList: MangaOnlineChapter[]
  ) => {
    const totalPages = Math.max(1, Math.ceil(totalItems / CHAPTERS_PER_PAGE));
    if (totalPages <= 1) return null;
    const start = currentPage * CHAPTERS_PER_PAGE;
    const slice = orderedList.slice(start, start + CHAPTERS_PER_PAGE);
    const firstLabel = slice[0]?.number ?? 'S/N';
    const lastLabel = slice[slice.length - 1]?.number ?? 'S/N';
    return (
      <div className="mt-3 flex flex-wrap items-center justify-between gap-2 rounded-md border border-[var(--border-soft)] bg-slate-950/50 px-3 py-2 text-[11px] text-[var(--text-muted)]">
        <span>
          Mostrando <strong>{start + 1}–{Math.min(start + CHAPTERS_PER_PAGE, totalItems)}</strong> de <strong>{totalItems}</strong>
          {' '}· Cap. {firstLabel} → {lastLabel}
        </span>
        <div className="flex items-center gap-1">
          <button
            type="button"
            disabled={currentPage === 0}
            onClick={() => onChange(0)}
            className="rounded border border-[var(--border-medium)] px-2 py-1 text-[10px] font-bold hover:text-white disabled:opacity-40"
          >
            Inicio
          </button>
          <button
            type="button"
            disabled={currentPage === 0}
            onClick={() => onChange(currentPage - 1)}
            className="rounded border border-[var(--border-medium)] p-1 hover:text-white disabled:opacity-40"
            aria-label="Página anterior de capítulos"
          >
            <ChevronLeft className="h-3.5 w-3.5" />
          </button>
          <span className="px-2 font-bold tabular-nums text-[var(--text-main)]">
            {currentPage + 1} / {totalPages}
          </span>
          <button
            type="button"
            disabled={currentPage >= totalPages - 1}
            onClick={() => onChange(currentPage + 1)}
            className="rounded border border-[var(--border-medium)] p-1 hover:text-white disabled:opacity-40"
            aria-label="Página siguiente de capítulos"
          >
            <ChevronRight className="h-3.5 w-3.5" />
          </button>
          <button
            type="button"
            disabled={currentPage >= totalPages - 1}
            onClick={() => onChange(totalPages - 1)}
            className="rounded border border-[var(--border-medium)] px-2 py-1 text-[10px] font-bold hover:text-white disabled:opacity-40"
          >
            Final
          </button>
        </div>
      </div>
    );
  };

  const renderBatchToolbar = (pool: MangaOnlineChapter[], pageSlice: MangaOnlineChapter[], seriesTitle: string, fallbackProvider: string) => (
    <div className="mt-2 flex flex-wrap items-center justify-between gap-2 rounded-md border border-[var(--border-soft)] bg-slate-900/50 px-3 py-2">
      <div className="flex flex-wrap items-center gap-1.5">
        <button
          type="button"
          onClick={() => selectBatchFromList(pageSlice, fallbackProvider, false)}
          className="rounded border border-[var(--border-medium)] px-2 py-1 text-[10px] font-bold text-[var(--text-muted)] hover:text-white"
        >
          Sel. página
        </button>
        <button
          type="button"
          onClick={() => selectBatchFromList(pool, fallbackProvider, true)}
          className="rounded border border-[var(--border-medium)] px-2 py-1 text-[10px] font-bold text-[var(--text-muted)] hover:text-white"
          title={`Selecciona hasta ${MAX_BATCH_DOWNLOADS} capítulos aún no descargados`}
        >
          Sel. pendientes (máx. {MAX_BATCH_DOWNLOADS})
        </button>
        {selectedBatchKeys.size > 0 && (
          <button
            type="button"
            onClick={() => setSelectedBatchKeys(new Set())}
            className="rounded border border-[var(--border-medium)] px-2 py-1 text-[10px] font-bold text-slate-400 hover:text-white"
          >
            Limpiar ({selectedBatchKeys.size})
          </button>
        )}
      </div>

      <div className="flex items-center gap-2">
        {batchProgress?.active ? (
          <>
            <span className="text-[11px] font-bold text-emerald-300">
              {batchProgress.done}/{batchProgress.total} · {batchProgress.currentLabel}
            </span>
            <button
              type="button"
              onClick={() => { batchCancelRef.current = true; }}
              className="inline-flex items-center gap-1 rounded bg-rose-600/80 px-2.5 py-1 text-[10px] font-bold text-white hover:bg-rose-600"
            >
              <X className="h-3 w-3" /> Cancelar
            </button>
          </>
        ) : (
          <button
            type="button"
            disabled={selectedBatchKeys.size === 0}
            onClick={() => void runBatchDownload(pool, seriesTitle, fallbackProvider)}
            className="inline-flex items-center gap-1.5 rounded bg-[var(--accent-primary)] px-3 py-1 text-[10px] font-bold text-white hover:bg-[var(--accent-primary-hover)] disabled:cursor-not-allowed disabled:opacity-40"
          >
            <Download className="h-3 w-3" />
            Descargar seleccionados ({selectedBatchKeys.size})
          </button>
        )}
      </div>

      {batchProgress && !batchProgress.active && (
        <p className="w-full text-[11px] font-bold text-emerald-300">
          Lote finalizado: {batchProgress.done} descargados{batchProgress.failed > 0 ? `, ${batchProgress.failed} con error` : ''} (secuencial, pausa {BATCH_COOLDOWN_MS}ms).
        </p>
      )}
    </div>
  );

  return (
    <div className="mx-auto max-w-7xl space-y-6 animate-fadeIn">
      <section className="flex flex-col gap-4 lg:flex-row lg:items-end lg:justify-between">
        <div>
          <div className="flex items-center gap-3 text-[var(--text-main)]">
            <BookOpen className="h-7 w-7 text-[var(--accent-primary)]" />
            <h1 className="text-3xl font-black tracking-tight">Manga</h1>
          </div>
          <p className="mt-2 max-w-2xl text-sm text-[var(--text-muted)]">
            Biblioteca multi-fuente con calidad máxima por defecto, vinculación de fuentes similares, orden global correcto y descargas offline por lote con límite seguro.
          </p>
        </div>

        <div className="flex w-full flex-col gap-2 sm:flex-row sm:items-end lg:w-[44rem]">
          <label className="flex min-w-44 flex-col gap-1.5">
            <span className="text-[10px] font-bold uppercase tracking-wider text-[var(--text-dim)]">
              {mode === 'local' ? 'Filtrar fuente' : 'Servidor'}
            </span>
            {mode === 'local' ? (
              <select
                value={localSourceFilter}
                onChange={event => setLocalSourceFilter(event.target.value)}
                className="h-10 rounded-lg border border-[var(--border-medium)] bg-slate-950/70 px-3 text-sm font-bold text-[var(--text-main)] outline-none transition-colors focus:border-[var(--accent-primary)]"
                aria-label="Filtrar biblioteca por fuente"
              >
                <option value="">Todas las fuentes</option>
                {onlineProviders.map(provider => (
                  <option key={provider.id} value={provider.id}>
                    {provider.label}
                  </option>
                ))}
              </select>
            ) : (
              <select
                value={selectedProviderId}
                onChange={event => handleProviderChange(event.target.value)}
                className="h-10 rounded-lg border border-[var(--border-medium)] bg-slate-950/70 px-3 text-sm font-bold text-[var(--text-main)] outline-none transition-colors focus:border-[var(--accent-primary)]"
                aria-label="Servidor de manga"
              >
                {onlineProviders.map(provider => (
                  <option key={provider.id} value={provider.id}>
                    {provider.label}{provider.enabled ? '' : ' · pendiente'}
                  </option>
                ))}
              </select>
            )}
          </label>
          <form onSubmit={handleSubmit} className="flex min-w-0 flex-1 flex-col gap-2 sm:flex-row">
            <div className="relative min-w-0 flex-1">
              <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-[var(--text-dim)]" />
              <input
                value={query}
                onChange={event => setQuery(event.target.value)}
                placeholder={mode === 'local' ? 'Filtrar manga local...' : `Buscar manga en ${selectedProvider.label}...`}
                className="w-full rounded-lg border border-[var(--border-medium)] bg-slate-950/70 py-2.5 pl-9 pr-3 text-sm text-[var(--text-main)] outline-none transition-colors focus:border-[var(--accent-primary)]"
              />
            </div>
            <button
              type="submit"
              disabled={mode === 'online' && !selectedProvider.enabled}
              className="inline-flex min-h-10 items-center justify-center gap-2 rounded-lg bg-[var(--accent-primary)] px-4 text-sm font-bold text-white transition-colors hover:bg-[var(--accent-primary-hover)] disabled:cursor-not-allowed disabled:opacity-50"
            >
              {onlineLoading ? <Loader2 className="h-4 w-4 animate-spin" /> : <Search className="h-4 w-4" />}
              Buscar
            </button>
          </form>
        </div>
      </section>

      <div className="inline-flex rounded-lg border border-[var(--border-medium)] bg-slate-950/60 p-1" role="tablist" aria-label="Origen de manga">
        <button
          type="button"
          role="tab"
          aria-selected={mode === 'local'}
          onClick={() => setMode('local')}
          className={`rounded-md px-4 py-2 text-sm font-bold transition-colors ${mode === 'local' ? 'bg-[var(--accent-primary)] text-white' : 'text-[var(--text-muted)] hover:text-[var(--text-main)]'}`}
        >
          Biblioteca local
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={mode === 'online'}
          onClick={() => setMode('online')}
          className={`rounded-md px-4 py-2 text-sm font-bold transition-colors ${mode === 'online' ? 'bg-[var(--accent-primary)] text-white' : 'text-[var(--text-muted)] hover:text-[var(--text-main)]'}`}
        >
          Buscar en {selectedProvider.label}
        </button>
      </div>

      <section className="grid gap-4 md:grid-cols-3">
        <div className="rounded-lg border border-[var(--border-medium)] bg-slate-900/45 p-4">
          <div className="flex items-center gap-3">
            <Database className="h-5 w-5 text-sky-300" />
            <span className="text-xs font-bold uppercase tracking-wider text-[var(--text-dim)]">Biblioteca</span>
          </div>
          <p className="mt-3 text-2xl font-black">{total}</p>
          <p className="text-xs text-[var(--text-muted)]">Registros locales de manga.</p>
        </div>
        <div className="rounded-lg border border-[var(--border-medium)] bg-slate-900/45 p-4">
          <div className="flex items-center gap-3">
            <ShieldCheck className="h-5 w-5 text-emerald-300" />
            <span className="text-xs font-bold uppercase tracking-wider text-[var(--text-dim)]">Fuentes activas</span>
          </div>
          <p className="mt-3 text-2xl font-black">{activeOnlineProviderCount}</p>
          <p className="text-xs text-[var(--text-muted)]">MangaDex, ZonaTMO y ShadeManga.</p>
        </div>
        <div className="rounded-lg border border-[var(--border-medium)] bg-slate-900/45 p-4">
          <div className="flex items-center gap-3">
            <Download className="h-5 w-5 text-violet-300" />
            <span className="text-xs font-bold uppercase tracking-wider text-[var(--text-dim)]">Calidad y lote</span>
          </div>
          <p className="mt-3 text-2xl font-black">Máxima</p>
          <p className="text-xs text-[var(--text-muted)]">Resolución original · hasta {MAX_BATCH_DOWNLOADS} caps/lote.</p>
        </div>
      </section>

      {mode === 'online' ? (
        <section className="space-y-4">
          <MangaGenrePanel
            genreTags={genreTags}
            topicTags={topicTags}
            selectedGenres={selectedGenres}
            selectedTags={selectedTags}
            onGenresChange={setSelectedGenres}
            onTagsChange={setSelectedTags}
            statusFilter={statusFilter}
            onStatusChange={setStatusFilter}
            onSearch={() => void runOnlineSearch(0)}
            hasNoSourceTags={!tags.length && selectedProvider.id !== 'mangadex'}
          />

          {!onlineResults.length && !query.trim() && (
            <section className="space-y-3">
              <div className="flex items-center justify-between"><h2 className="text-sm font-bold text-[var(--text-main)]">Obras recientes en {selectedProvider.label}</h2>{recentLoading && <Loader2 className="h-4 w-4 animate-spin text-[var(--accent-primary)]" />}</div>
              {recentResults.length ? (
                <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
                  {recentResults.map(item => (
                    <button key={`recent-${item.id}`} type="button" onClick={() => handleSelectOnline(item)} className="group overflow-hidden rounded-lg border border-[var(--border-medium)] bg-slate-900/55 text-left transition-transform hover:-translate-y-0.5 hover:border-[var(--accent-primary)]">
                      <div className="relative aspect-[3/4] bg-slate-950">
                        {item.coverUrl ? <img src={item.coverUrl} alt="" loading="lazy" decoding="async" referrerPolicy="no-referrer" className="h-full w-full object-cover transition-transform group-hover:scale-[1.02]" /> : <div className="flex h-full items-center justify-center"><BookOpen className="h-8 w-8 text-[var(--text-dim)]" /></div>}
                        <span className={`absolute left-2 top-2 rounded border bg-slate-950/88 px-1.5 py-0.5 text-[9px] font-bold uppercase ${getSourceBadgeClass(selectedProvider.id)}`}>{selectedProvider.label}</span>
                      </div>
                      <div className="p-3"><h3 className="line-clamp-2 text-xs font-bold text-[var(--text-main)]">{item.title}</h3></div>
                    </button>
                  ))}
                </div>
              ) : (
                <p className="rounded-lg border border-dashed border-[var(--border-medium)] p-5 text-center text-xs text-[var(--text-muted)]">No hay una muestra reciente disponible para esta fuente.</p>
              )}
            </section>
          )}

          {onlineLoading ? (
            <div className="flex min-h-48 items-center justify-center gap-2 text-sm text-[var(--text-muted)]">
              <Loader2 className="h-5 w-5 animate-spin text-[var(--accent-primary)]" />
              Buscando en {selectedProvider.label}...
            </div>
          ) : onlineResults.length === 0 ? (
            <div className="rounded-lg border border-dashed border-[var(--border-medium)] bg-slate-950/40 p-8 text-center text-sm text-[var(--text-muted)]">
              {selectedProvider.enabled
                ? `Escribe un título para consultar ${selectedProvider.label}.`
                : `${selectedProvider.label} está pendiente de autorización y no puede consultarse todavía.`}
            </div>
          ) : (
            <section className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4">
              {onlineResults.map(item => (
                <button
                  type="button"
                  key={item.id}
                  onClick={() => handleSelectOnline(item)}
                  className="group overflow-hidden rounded-lg border border-[var(--border-medium)] bg-slate-900/55 text-left transition-transform hover:-translate-y-0.5 hover:border-[var(--accent-primary)]"
                >
                  <div className="relative aspect-[3/4] bg-slate-950">
                    {item.coverUrl ? (
                      <img src={item.coverUrl} alt="" loading="lazy" decoding="async" referrerPolicy="no-referrer" className="h-full w-full object-cover transition-transform group-hover:scale-[1.02]" />
                    ) : <div className="flex h-full items-center justify-center"><BookOpen className="h-10 w-10 text-[var(--text-dim)]" /></div>}
                    <span className={`absolute left-2 top-2 rounded border bg-slate-950/88 px-1.5 py-0.5 text-[9px] font-bold uppercase ${getSourceBadgeClass(selectedProvider.id)}`}>{selectedProvider.label}</span>
                  </div>
                  <div className="p-4">
                    <h2 className="line-clamp-2 text-sm font-bold text-[var(--text-main)]">{item.title}</h2>
                    <p className="mt-2 text-xs text-[var(--text-muted)]">{[item.year, item.status].filter(Boolean).join(' · ') || 'Dato no disponible'}</p>
                  </div>
                </button>
              ))}
            </section>
          )}

          {!onlineLoading && onlineResults.length > 0 && (
            <div className="flex items-center justify-center gap-3 pt-2">
              <button type="button" disabled={onlinePage === 0} onClick={() => void runOnlineSearch(onlinePage - 1)} className="rounded-md border border-[var(--border-medium)] px-3 py-2 text-xs font-bold text-[var(--text-muted)] hover:text-[var(--text-main)] disabled:cursor-not-allowed disabled:opacity-40">Anterior</button>
              <span className="text-xs font-bold text-[var(--text-dim)]">Página {onlinePage + 1}</span>
              <button type="button" disabled={!onlineHasMore} onClick={() => void runOnlineSearch(onlinePage + 1)} className="rounded-md border border-[var(--border-medium)] px-3 py-2 text-xs font-bold text-[var(--text-muted)] hover:text-[var(--text-main)] disabled:cursor-not-allowed disabled:opacity-40">Siguiente</button>
            </div>
          )}

          {selectedOnline && (
            <Modal isOpen={detailOpen} onClose={clearDetail} title={`Ficha de ${selectedOnline.title}`} size="xl">
              <div className="flex flex-col gap-4 md:flex-row">
                {selectedOnline.coverUrl && <img src={selectedOnline.coverUrl} alt="" referrerPolicy="no-referrer" className="h-40 w-28 rounded-md object-cover" />}
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <h2 className="text-xl font-black text-[var(--text-main)]">{selectedOnline.title}</h2>
                    <span className={`rounded border px-2 py-0.5 text-[10px] font-bold uppercase ${getSourceBadgeClass(selectedProvider.id)}`}>{selectedProvider.label}</span>
                  </div>
                  <p className="mt-1 text-xs text-[var(--text-muted)]">{selectedOnline.year || 'Año no disponible'} · {chapters.length} capítulos</p>
                  {detailLoading ? <div className="mt-4 flex items-center gap-2 text-sm text-[var(--text-muted)]"><Loader2 className="h-4 w-4 animate-spin" /> Cargando ficha y capítulos...</div> : <p className="mt-3 text-sm leading-6 text-[var(--text-muted)]">{selectedOnline.synopsis || 'Sinopsis no disponible en la fuente.'}</p>}
                  {selectedOnline.translation?.translated && <p className="mt-2 text-[11px] font-bold text-emerald-300">Sinopsis traducida al español por LibreTranslate.</p>}
                  {!detailLoading && selectedOnline.tags?.length ? <div className="mt-3 flex flex-wrap gap-1.5">{selectedOnline.tags.map(tag => <span key={tag} className="rounded-full bg-slate-800 px-2 py-1 text-[10px] text-[var(--text-muted)]">{tag}</span>)}</div> : null}
                  <div className="mt-3 flex flex-wrap items-center gap-3">
                    <a href={selectedOnline.sourceUrl} target="_blank" rel="noreferrer" className="inline-flex items-center gap-2 text-xs font-bold text-[var(--accent-primary)] hover:underline">
                      Abrir ficha de {selectedProvider.label} <ExternalLink className="h-3.5 w-3.5" />
                    </a>
                    <button type="button" onClick={handleAddToLibrary} disabled={saveLoading} className="inline-flex items-center gap-2 rounded-md bg-[var(--accent-primary)] px-3 py-2 text-xs font-bold text-white disabled:opacity-50"><Plus className="h-3.5 w-3.5" /> {saveLoading ? 'Guardando...' : 'Agregar a biblioteca'}</button>
                  </div>
                  {saveMessage && <p className="mt-2 text-xs font-bold text-emerald-300">{saveMessage}</p>}
                </div>
              </div>

              <div className="mt-5 border-t border-[var(--border-soft)] pt-4">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <h3 className="text-sm font-bold text-[var(--text-main)]">
                    Capítulos disponibles ({sortedOnlineChapters.length})
                  </h3>
                  {sortedOnlineChapters.length > 1 && (
                    <button
                      type="button"
                      onClick={toggleChapterSort}
                      className="flex items-center gap-1.5 rounded-md border border-[var(--border-medium)] bg-[var(--bg-elevated)] px-2.5 py-1 text-[var(--text-muted)] hover:text-[var(--text-main)]"
                      title={chapterSort === 'asc' ? 'Ordenado de menor a mayor (clic para mayor a menor)' : 'Ordenado de mayor a menor (clic para menor a mayor)'}
                    >
                      <ArrowUpDown className="h-3.5 w-3.5" />
                      <span className="text-[10px] font-bold uppercase">
                        {chapterSort === 'asc' ? 'Menor → Mayor' : 'Mayor → Menor'}
                      </span>
                    </button>
                  )}
                </div>

                {!chaptersLoading && sortedOnlineChapters.length > 0 && renderBatchToolbar(sortedOnlineChapters, pagedOnlineChapters, selectedOnline.title, selectedProvider.id)}

                {chaptersLoading ? (
                  <div className="flex items-center gap-2 py-5 text-sm text-[var(--text-muted)]"><Loader2 className="h-4 w-4 animate-spin" /> Cargando capítulos...</div>
                ) : sortedOnlineChapters.length === 0 ? (
                  <p className="py-5 text-sm text-[var(--text-muted)]">No hay capítulos en español o inglés para esta obra.</p>
                ) : (
                  <>
                    <div className="mt-3 grid gap-2 sm:grid-cols-2 lg:grid-cols-3">
                      {pagedOnlineChapters.map(chapter => {
                        const key = batchKeyFor(chapter, selectedProvider.id);
                        return (
                          <ChapterListItem
                            key={`${chapter.id}-${chapter.language}`}
                            chapter={chapter}
                            offline={Boolean(findOfflineChapter(chapter, offlineChapters))}
                            selectable
                            selected={selectedBatchKeys.has(key)}
                            onToggleSelect={() => toggleBatchSelection(key)}
                            onOpen={() => selectedOnline && handleOpenAnyChapter(chapter, selectedOnline.title, selectedProvider.id)}
                            onDownload={() => selectedOnline && handleDownloadChapter(chapter, selectedOnline.title, selectedProvider.id)}
                            downloadLoading={downloadingChapters.has(chapter.id)}
                          />
                        );
                      })}
                    </div>
                    {onlineChapterTotalPages > 1 && renderChapterPager(onlineChapterPage, sortedOnlineChapters.length, setOnlineChapterPage, sortedOnlineChapters)}
                  </>
                )}
              </div>
            </Modal>
          )}

          {chapterError && (
            <div className="flex items-center justify-between gap-3 rounded-lg border border-rose-400/30 bg-rose-950/25 px-4 py-3 text-sm text-rose-200">
              <span>{chapterError}</span>
              <button
                type="button"
                onClick={() => {
                  if (!readerChapter) return;
                  const seriesTitle = readerSeriesTitle || selectedOnline?.title || selectedLocal?.title || '';
                  void handleOpenAnyChapter(readerChapter, seriesTitle, readerProviderId);
                }}
                className="inline-flex items-center gap-2 rounded-md bg-rose-900/50 px-3 py-2 text-xs font-bold"
              >
                <RefreshCw className="h-3.5 w-3.5" /> Reintentar
              </button>
            </div>
          )}

          {readerLoading && (
            <div className="flex items-center justify-center gap-2 rounded-lg border border-[var(--border-medium)] bg-slate-950/40 py-8 text-sm text-[var(--text-muted)]">
              <Loader2 className="h-5 w-5 animate-spin text-[var(--accent-primary)]" />
              Preparando capítulo en calidad máxima...
            </div>
          )}

          {reader && readerChapter && (
            <MangaReader
              title={readerSeriesTitle || selectedOnline?.title || selectedLocal?.title || 'Manga'}
              chapterLabel={`Cap. ${readerChapter.number ?? 'S/N'} · ${getSourceLabel(readerProviderId)}`}
              pages={reader.pages}
              totalPages={reader.totalPages}
              quality={reader.quality}
              onPageRequest={offlineReaderKey ? loadOfflinePage : undefined}
              onPagesBatchRequest={offlineReaderKey ? loadOfflinePagesBatch : undefined}
              downloadLoading={downloadingChapters.has(readerChapter.id)}
              onClose={() => { setReader(null); setReaderChapter(null); setOfflineReaderKey(''); setOfflineReaderSeries(''); }}
              onDownload={() => {
                if (!readerChapter) return;
                const seriesTitle = readerSeriesTitle || selectedOnline?.title || selectedLocal?.title || '';
                if (seriesTitle) void handleDownloadChapter(readerChapter, seriesTitle, readerProviderId);
              }}
            />
          )}
        </section>
      ) : (
        <section className="space-y-4">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div role="tablist" aria-label="Filtrar biblioteca local" className="flex flex-wrap gap-1.5">
              {([
                { id: 'all', label: 'Todos' },
                { id: 'reading', label: 'Viendo' },
                { id: 'plan_to_read', label: 'Pendiente' },
                { id: 'dropped', label: 'Abandonado' },
                { id: 'favorite', label: 'Favorito' }
              ] as const).map(tab => {
                const isActive = libraryFilter === tab.id;
                return (
                  <button
                    key={tab.id}
                    type="button"
                    role="tab"
                    aria-selected={isActive}
                    onClick={() => setLibraryFilter(tab.id)}
                    className={`rounded-full border px-3 py-1.5 text-xs font-semibold transition-colors ${
                      isActive
                        ? 'border-[var(--accent-primary)] bg-[var(--accent-soft)] text-[var(--accent-primary)]'
                        : 'border-[var(--border-soft)] bg-slate-900/60 text-[var(--text-muted)] hover:border-[var(--border-strong)] hover:text-[var(--text-main)]'
                    }`}
                  >
                    {tab.label}
                  </button>
                );
              })}
            </div>
            <div className="flex items-center gap-2">
              <button
                type="button"
                onClick={() => void handleOpenMangaLibraryFolder()}
                className="inline-flex items-center gap-2 rounded-md border border-[var(--border-medium)] bg-[var(--bg-elevated)] px-3 py-1.5 text-xs font-bold text-[var(--text-muted)] hover:text-[var(--text-main)]"
              >
                <Database className="h-3.5 w-3.5" /> Ver carpeta de descargas
              </button>
              {libraryFolderMessage && <span className="text-[11px] text-emerald-300">{libraryFolderMessage}</span>}
            </div>
          </div>

          {loading ? (
            <div className="flex min-h-72 items-center justify-center text-sm text-[var(--text-muted)]">
              Cargando biblioteca de manga...
            </div>
          ) : manga.length === 0 ? (
            <div className="rounded-lg border border-dashed border-[var(--border-medium)] bg-slate-950/40 p-8 text-center">
              <BookOpen className="mx-auto h-10 w-10 text-[var(--text-dim)]" />
              <h2 className="mt-4 text-lg font-bold text-[var(--text-main)]">
                {libraryFilter === 'all' && !localSourceFilter ? 'La sección de manga está lista, pero vacía' : 'Nada con este filtro todavía'}
              </h2>
              <p className="mx-auto mt-2 max-w-2xl text-sm text-[var(--text-muted)]">
                {libraryFilter === 'all' && !localSourceFilter
                  ? 'Busca una obra en MangaDex, ZonaTMO o ShadeManga para consultar su ficha y capítulos sin llenar automáticamente tu biblioteca local.'
                  : 'Cambia el estado, la fuente filtrada o prueba con otra pestaña.'}
              </p>
            </div>
          ) : (
            <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4">
              {manga.map(item => {
                const extraSources = Math.max(0, Number(item.linked_sources_count || 1) - 1);
                return (
                  <button key={item.id} type="button" onClick={() => void handleSelectLocal(item)} className="group overflow-hidden rounded-lg border border-[var(--border-medium)] bg-slate-900/55 text-left transition-transform hover:-translate-y-0.5 hover:border-[var(--accent-primary)]">
                    <div className="relative aspect-[3/4] bg-slate-950">
                      {item.cover_image ? (
                        <img src={item.cover_image} alt="" loading="lazy" decoding="async" referrerPolicy="no-referrer" className="h-full w-full object-cover transition-transform group-hover:scale-[1.02]" />
                      ) : (
                        <div className="flex h-full items-center justify-center"><BookOpen className="h-10 w-10 text-[var(--text-dim)]" /></div>
                      )}
                      <div className="absolute left-2 top-2 flex flex-wrap gap-1">
                        <span className={`rounded border bg-slate-950/88 px-1.5 py-0.5 text-[9px] font-bold uppercase ${getSourceBadgeClass(item.source)}`}>
                          {getSourceLabel(item.source)}
                        </span>
                        {extraSources > 0 && (
                          <span className="rounded border border-emerald-500/30 bg-slate-950/88 px-1.5 py-0.5 text-[9px] font-bold text-emerald-200">
                            +{extraSources}
                          </span>
                        )}
                      </div>
                    </div>
                    <div className="p-4">
                      <h2 className="line-clamp-2 text-sm font-bold text-[var(--text-main)]">{item.title}</h2>
                      <p className="mt-2 text-xs text-[var(--text-muted)]">{[item.year, item.chapters ? `${item.chapters} caps` : null].filter(Boolean).join(' · ') || 'Dato no disponible'}</p>
                      {Boolean(item.favorite) && <span className="mt-2 inline-block status-badge bg-amber-500/15 text-amber-300">Favorito</span>}
                    </div>
                  </button>
                );
              })}
            </div>
          )}
        </section>
      )}

      {selectedLocal && (
        <Modal isOpen={detailOpen && mode === 'local'} onClose={clearDetail} title={`Ficha de ${selectedLocal.title}`} size="xl">
          <div className="flex flex-col gap-4 md:flex-row">
            {selectedLocal.cover_image && <img src={selectedLocal.cover_image} alt="" referrerPolicy="no-referrer" className="h-40 w-28 rounded-md object-cover" />}
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-2">
                <h2 className="text-xl font-black text-[var(--text-main)]">{selectedLocal.title}</h2>
                <span className={`rounded border px-2 py-0.5 text-[10px] font-bold uppercase ${getSourceBadgeClass(selectedLocal.source)}`}>
                  Principal: {getSourceLabel(selectedLocal.source)}
                </span>
              </div>
              <p className="mt-1 text-xs text-[var(--text-muted)]">
                Biblioteca local · {selectedLocal.year || 'Año no disponible'} · {localChapters.length} capítulos en {groupedLocalSources.length || 1} fuente(s) · {offlineChapters.length} descargados
              </p>
              {detailLoading ? (
                <div className="mt-4 flex items-center gap-2 text-sm text-[var(--text-muted)]"><Loader2 className="h-4 w-4 animate-spin" /> Cargando información...</div>
              ) : (
                <>
                  <p className="mt-3 text-sm leading-6 text-[var(--text-muted)]">{selectedLocal.synopsis || 'Sinopsis no disponible.'}</p>
                  {selectedLocal.translation?.translated && <p className="mt-2 text-[11px] font-bold text-emerald-300">Sinopsis traducida al español por LibreTranslate.</p>}

                  <div className="mt-4 flex flex-wrap items-center gap-1.5">
                    {([
                      { id: 'reading', label: 'Viendo' },
                      { id: 'plan_to_read', label: 'Pendiente' },
                      { id: 'dropped', label: 'Abandonado' }
                    ] as const).map(status => {
                      const isActive = selectedLocal.read_status === status.id;
                      return (
                        <button
                          key={status.id}
                          type="button"
                          disabled={statusUpdating}
                          onClick={() => void handleUpdateMangaStatus({ read_status: status.id })}
                          className={`rounded-full border px-2.5 py-1 text-[11px] font-semibold transition-colors disabled:opacity-50 ${
                            isActive
                              ? 'border-[var(--accent-primary)] bg-[var(--accent-soft)] text-[var(--accent-primary)]'
                              : 'border-[var(--border-soft)] bg-slate-900/60 text-[var(--text-muted)] hover:border-[var(--border-strong)] hover:text-[var(--text-main)]'
                          }`}
                        >
                          {status.label}
                        </button>
                      );
                    })}
                    <button
                      type="button"
                      disabled={statusUpdating}
                      onClick={() => void handleUpdateMangaStatus({ favorite: !selectedLocal.favorite })}
                      aria-pressed={Boolean(selectedLocal.favorite)}
                      className={`rounded-full border px-2.5 py-1 text-[11px] font-semibold transition-colors disabled:opacity-50 ${
                        selectedLocal.favorite
                          ? 'border-amber-400 bg-amber-500/15 text-amber-300'
                          : 'border-[var(--border-soft)] bg-slate-900/60 text-[var(--text-muted)] hover:border-[var(--border-strong)] hover:text-[var(--text-main)]'
                      }`}
                    >
                      {selectedLocal.favorite ? '★ Favorito' : '☆ Favorito'}
                    </button>
                    <button
                      type="button"
                      disabled={syncingChapters}
                      onClick={() => void handleSyncAllChapters()}
                      className="inline-flex items-center gap-1.5 rounded-full border border-emerald-500/30 bg-emerald-500/10 px-2.5 py-1 text-[11px] font-semibold text-emerald-300 hover:bg-emerald-500/20 disabled:opacity-50"
                    >
                      <RefreshCw className={`h-3 w-3 ${syncingChapters ? 'animate-spin' : ''}`} />
                      {syncingChapters ? 'Sincronizando...' : 'Actualizar capítulos'}
                    </button>
                    <button
                      type="button"
                      onClick={() => void handleOpenMangaLibraryFolder()}
                      className="inline-flex items-center gap-1.5 rounded-full border border-[var(--border-soft)] bg-slate-900/60 px-2.5 py-1 text-[11px] font-semibold text-[var(--text-muted)] hover:border-[var(--border-strong)] hover:text-[var(--text-main)]"
                      title="Abre la carpeta donde se guardan los capítulos descargados"
                    >
                      <Database className="h-3 w-3" /> Ver carpeta
                    </button>
                  </div>
                  {libraryFolderMessage && <p className="mt-1.5 text-[11px] text-emerald-300">{libraryFolderMessage}</p>}
                </>
              )}
            </div>
          </div>

          {/* Panel de series similares en otras fuentes */}
          <div className="mt-5 rounded-lg border border-[var(--border-soft)] bg-slate-950/40 p-3.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <Link2 className="h-4 w-4 text-[var(--accent-primary)]" />
                <span className="text-xs font-bold text-[var(--text-main)]">Vincular series similares en otras fuentes</span>
              </div>
              <button
                type="button"
                disabled={similarLoading}
                onClick={() => void handleFindSimilarSources()}
                className="inline-flex items-center gap-1.5 rounded-md border border-[var(--border-medium)] bg-[var(--bg-elevated)] px-2.5 py-1 text-[11px] font-bold text-[var(--text-main)] hover:border-[var(--accent-primary)] disabled:opacity-50"
              >
                {similarLoading ? <Loader2 className="h-3 w-3 animate-spin" /> : <Search className="h-3 w-3" />}
                {similarChecked ? 'Buscar de nuevo' : 'Buscar coincidencias'}
              </button>
            </div>
            {similarMatches.length > 0 && (
              <div className="mt-3 grid gap-2 sm:grid-cols-2">
                {similarMatches.map(match => {
                  const busy = linkingKey === `${match.source}:${match.externalId}`;
                  return (
                    <div key={`${match.source}:${match.externalId}`} className="flex items-center gap-3 rounded-md border border-[var(--border-soft)] bg-slate-900/60 p-2">
                      {match.coverUrl ? (
                        <img src={match.coverUrl} alt="" referrerPolicy="no-referrer" className="h-14 w-10 shrink-0 rounded object-cover" />
                      ) : (
                        <div className="flex h-14 w-10 shrink-0 items-center justify-center rounded bg-slate-950"><BookOpen className="h-4 w-4 text-[var(--text-dim)]" /></div>
                      )}
                      <div className="min-w-0 flex-1">
                        <p className="truncate text-xs font-bold text-[var(--text-main)]" title={match.title}>{match.title}</p>
                        <p className="mt-0.5 flex items-center gap-1.5 text-[10px] text-[var(--text-muted)]">
                          <span className={`rounded border px-1 py-0.5 text-[9px] font-bold uppercase ${getSourceBadgeClass(match.source)}`}>{match.providerLabel}</span>
                          <span>{match.similarity}% similitud</span>
                        </p>
                        <div className="mt-1.5 flex flex-wrap gap-1.5">
                          <button
                            type="button"
                            disabled={Boolean(linkingKey)}
                            onClick={() => void handleLinkSource(match, false)}
                            className="rounded bg-[var(--accent-primary)] px-2 py-0.5 text-[10px] font-bold text-white hover:bg-[var(--accent-primary-hover)] disabled:opacity-50"
                          >
                            {busy ? 'Vinculando...' : 'Vincular'}
                          </button>
                          <button
                            type="button"
                            disabled={Boolean(linkingKey)}
                            onClick={() => void handleLinkSource(match, true)}
                            className="rounded border border-[var(--border-medium)] px-2 py-0.5 text-[10px] font-bold text-[var(--text-muted)] hover:text-white disabled:opacity-50"
                          >
                            Vincular y priorizar
                          </button>
                        </div>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
            {similarChecked && !similarLoading && similarMatches.length === 0 && (
              <p className="mt-2 text-[11px] text-[var(--text-muted)]">No se encontraron nuevas fuentes sin vincular con coincidencia suficiente.</p>
            )}
          </div>

          {/* Capítulos agrupados en acordeones desplegables por fuente */}
          <div className="mt-5 border-t border-[var(--border-soft)] pt-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h3 className="text-sm font-bold text-[var(--text-main)]">
                Capítulos por fuente ({groupedLocalSources.length})
              </h3>
              {localChapters.length > 1 && (
                <button
                  type="button"
                  onClick={toggleChapterSort}
                  className="flex items-center gap-1.5 rounded-md border border-[var(--border-medium)] bg-[var(--bg-elevated)] px-2.5 py-1 text-[var(--text-muted)] hover:text-[var(--text-main)]"
                  title="Orden global sobre todos los capítulos de cada fuente"
                >
                  <ArrowUpDown className="h-3.5 w-3.5" />
                  <span className="text-[10px] font-bold uppercase">
                    {chapterSort === 'asc' ? 'Menor → Mayor' : 'Mayor → Menor'}
                  </span>
                </button>
              )}
            </div>

            {groupedLocalSources.length === 0 ? (
              <p className="py-5 text-sm text-[var(--text-muted)]">Esta obra todavía no tiene capítulos sincronizados.</p>
            ) : (
              <div className="mt-3 space-y-3">
                {groupedLocalSources.map(({ meta, chapters: srcChapters }) => {
                  const isExpanded = expandedSources.has(meta.source);
                  const currentPage = sourceChapterPages[meta.source] || 0;
                  const start = currentPage * CHAPTERS_PER_PAGE;
                  const pageSlice = srcChapters.slice(start, start + CHAPTERS_PER_PAGE);

                  return (
                    <div key={meta.source} className="overflow-hidden rounded-lg border border-[var(--border-medium)] bg-slate-950/35">
                      <div className="flex flex-wrap items-center justify-between gap-2 bg-slate-900/60 px-3 py-2.5">
                        <button
                          type="button"
                          onClick={() => toggleSourceAccordion(meta.source)}
                          className="flex min-w-0 flex-1 items-center gap-2 text-left"
                          aria-expanded={isExpanded}
                        >
                          <ChevronDown className={`h-4 w-4 shrink-0 text-[var(--text-muted)] transition-transform ${isExpanded ? 'rotate-0' : '-rotate-90'}`} />
                          <span className={`rounded border px-2 py-0.5 text-[10px] font-bold uppercase ${getSourceBadgeClass(meta.source)}`}>
                            {meta.label}
                          </span>
                          {meta.isPrimary && (
                            <span className="inline-flex items-center gap-1 rounded bg-amber-500/15 px-1.5 py-0.5 text-[9px] font-bold uppercase text-amber-300">
                              <Star className="h-2.5 w-2.5 fill-amber-300" /> Principal
                            </span>
                          )}
                          <span className="truncate text-xs text-[var(--text-muted)]">
                            {srcChapters.length} capítulos
                          </span>
                        </button>
                        <div className="flex items-center gap-1.5">
                          {!meta.isPrimary && (
                            <button
                              type="button"
                              onClick={() => void handleMakePrimarySource(meta.source)}
                              className="rounded border border-[var(--border-medium)] px-2 py-1 text-[10px] font-bold text-[var(--text-muted)] hover:border-amber-400 hover:text-amber-300"
                            >
                              Priorizar
                            </button>
                          )}
                          {groupedLocalSources.length > 1 && (
                            <button
                              type="button"
                              onClick={() => void handleUnlinkSource(meta.source)}
                              className="inline-flex items-center gap-1 rounded border border-rose-500/30 px-2 py-1 text-[10px] font-bold text-rose-300 hover:bg-rose-500/15"
                              title="Desvincular esta fuente"
                            >
                              <Unlink className="h-3 w-3" /> Quitar
                            </button>
                          )}
                        </div>
                      </div>

                      {isExpanded && (
                        <div className="border-t border-[var(--border-soft)] p-3">
                          {srcChapters.length === 0 ? (
                            <p className="py-3 text-xs text-[var(--text-muted)]">Sin capítulos disponibles en {meta.label}.</p>
                          ) : (
                            <>
                              {renderBatchToolbar(srcChapters, pageSlice, selectedLocal.title, meta.source)}
                              <div className="mt-3 grid gap-2 sm:grid-cols-2 lg:grid-cols-3">
                                {pageSlice.map(chapter => {
                                  const provId = chapter.source || meta.source;
                                  const offline = Boolean(findOfflineChapter(chapter, offlineChapters));
                                  const bKey = batchKeyFor(chapter, provId);
                                  return (
                                    <ChapterListItem
                                      key={`${provId}-${chapter.id}-${chapter.language}`}
                                      chapter={chapter}
                                      sourceLabel={groupedLocalSources.length > 1 ? getSourceLabel(provId) : undefined}
                                      offline={offline}
                                      showOnlineFallbackHint
                                      selectable
                                      selected={selectedBatchKeys.has(bKey)}
                                      onToggleSelect={() => toggleBatchSelection(bKey)}
                                      onOpen={() => handleOpenAnyChapter(chapter, selectedLocal.title, provId)}
                                      onDownload={() => handleDownloadChapter(chapter, selectedLocal.title, provId)}
                                      downloadLoading={downloadingChapters.has(chapter.id)}
                                    />
                                  );
                                })}
                              </div>
                              {renderChapterPager(
                                currentPage,
                                srcChapters.length,
                                page => setSourceChapterPages(prev => ({ ...prev, [meta.source]: page })),
                                srcChapters
                              )}
                            </>
                          )}
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        </Modal>
      )}

      {mode === 'local' && reader && readerChapter && (
        <MangaReader
          title={readerSeriesTitle || selectedLocal?.title || 'Manga'}
          chapterLabel={`Cap. ${readerChapter.number ?? 'S/N'} · ${getSourceLabel(readerProviderId)}`}
          pages={reader.pages}
          totalPages={reader.totalPages}
          quality={reader.quality}
          onPageRequest={offlineReaderKey ? loadOfflinePage : undefined}
          onPagesBatchRequest={offlineReaderKey ? loadOfflinePagesBatch : undefined}
          downloadLoading={downloadingChapters.has(readerChapter.id)}
          onClose={() => { setReader(null); setReaderChapter(null); setOfflineReaderKey(''); setOfflineReaderSeries(''); }}
          onDownload={() => {
            const title = readerSeriesTitle || selectedLocal?.title || '';
            if (readerChapter && title) void handleDownloadChapter(readerChapter, title, readerProviderId);
          }}
        />
      )}
    </div>
  );
};

export default Manga;

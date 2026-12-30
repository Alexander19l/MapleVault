import React from 'react';
import { Download, Loader2 } from 'lucide-react';
import type { MangaOnlineChapter } from '../../types';

interface ChapterListItemProps {
  chapter: MangaOnlineChapter;
  /** El capítulo ya existe descargado en el almacenamiento offline. */
  offline?: boolean;
  /**
   * Cuando no está descargado, indica que abrirlo transmitirá desde la
   * fuente en línea en vez de leerlo offline. Informativo, no bloquea nada:
   * la apertura siempre cae a online si no hay copia local.
   */
  showOnlineFallbackHint?: boolean;
  sourceLabel?: string;
  selectable?: boolean;
  selected?: boolean;
  onToggleSelect?: () => void;
  onOpen: () => void;
  onDownload?: () => void;
  downloadLoading?: boolean;
}

export const ChapterListItem: React.FC<ChapterListItemProps> = React.memo(({
  chapter,
  offline = false,
  showOnlineFallbackHint = false,
  sourceLabel,
  selectable = false,
  selected = false,
  onToggleSelect,
  onOpen,
  onDownload,
  downloadLoading = false
}) => {
  const label = chapter.title
    ? `Cap. ${chapter.number ?? 'S/N'} · ${chapter.title}`
    : `Cap. ${chapter.number ?? 'S/N'}`;

  return (
    <div
      data-testid="manga-chapter-row"
      className={`flex items-center justify-between gap-2.5 rounded-md border px-3 py-2 transition-colors ${
        selected
          ? 'border-[var(--accent-primary)] bg-[var(--accent-soft)]'
          : 'border-[var(--border-soft)] bg-slate-950/45 hover:border-[var(--border-medium)]'
      }`}
    >
      {selectable && onToggleSelect && (
        <input
          type="checkbox"
          checked={selected}
          onChange={onToggleSelect}
          aria-label={`Seleccionar ${label}`}
          className="h-4 w-4 shrink-0 cursor-pointer accent-[var(--accent-primary)]"
        />
      )}
      <button
        type="button"
        onClick={onOpen}
        className="min-w-0 flex-1 text-left"
      >
        <span
          data-testid="manga-chapter-label"
          className="block truncate text-sm font-bold text-[var(--text-main)] hover:text-[var(--accent-primary)]"
        >
          {label}
        </span>
        <span className="mt-1 flex flex-wrap items-center gap-1.5">
          <span className="status-badge bg-slate-800 text-[var(--text-dim)]">{chapter.language}</span>
          {sourceLabel && (
            <span className="status-badge bg-sky-500/15 text-sky-300">{sourceLabel}</span>
          )}
          {chapter.group && (
            <span className="status-badge max-w-36 truncate bg-slate-800 text-[var(--text-dim)]" title={chapter.group}>
              {chapter.group}
            </span>
          )}
          {offline && (
            <span className="status-badge bg-emerald-500/15 text-emerald-300" data-testid="manga-chapter-offline-badge">
              Descargado
            </span>
          )}
          {!offline && showOnlineFallbackHint && (
            <span className="status-badge bg-slate-800 text-[var(--text-dim)]" title="Se transmite desde la fuente en línea">
              Solo en línea
            </span>
          )}
        </span>
      </button>
      {onDownload && (
        <button
          type="button"
          onClick={onDownload}
          disabled={downloadLoading}
          className="shrink-0 rounded-md p-2 text-[var(--text-muted)] hover:bg-slate-800 hover:text-white disabled:opacity-50"
          aria-label="Descargar capítulo"
          title="Descargar capítulo"
        >
          {downloadLoading ? <Loader2 className="h-4 w-4 animate-spin" /> : <Download className="h-4 w-4" />}
        </button>
      )}
    </div>
  );
});
ChapterListItem.displayName = 'ChapterListItem';

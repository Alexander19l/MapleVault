/**
 * tauri_bridge.js — Puente window.electronAPI sobre Tauri v2 invoke.
 * Single source of truth: embebido en Rust via include_str!("tauri_bridge.js")
 * y probado directamente en Chrome headless por scripts/verify-rust-phase2-bridge.mjs.
 *
 * REGLAS DE SEGURIDAD:
 * - Solo canales IPC explícitamente registrados aquí.
 * - Pre-validación de protocolo (http/https) y extensiones peligrosas antes de invocar Rust.
 * - Rust repite toda validación de forma autoritativa (cierre de S8).
 */
(function () {
  if (typeof window === 'undefined' || window.electronAPI) return;

  function tauriInvoke(cmd, args) {
    const internals = window.__TAURI_INTERNALS__;
    if (!internals || typeof internals.invoke !== 'function') {
      return Promise.reject(new Error('Tauri IPC no está disponible en este entorno.'));
    }
    return internals.invoke(cmd, args || {});
  }

  const DANGEROUS_EXTENSIONS = new Set([
    '.exe', '.bat', '.cmd', '.sh', '.ps1', '.psm1', '.psd1',
    '.vbs', '.vbe', '.js', '.jse', '.wsf', '.wsh', '.msi',
    '.msc', '.reg', '.hta', '.cpl', '.scr', '.inf', '.pif',
    '.lnk', '.com', '.app', '.dmg', '.deb', '.rpm', '.run'
  ]);

  function isSafeFileExtension(filePath) {
    if (typeof filePath !== 'string' || filePath.trim().length === 0) return false;
    const lower = filePath.toLowerCase();
    for (const ext of DANGEROUS_EXTENSIONS) {
      if (lower.endsWith(ext)) return false;
    }
    return true;
  }

  function isSafeExternalUrl(url) {
    if (typeof url !== 'string') return false;
    try {
      const parsed = new URL(url);
      return (parsed.protocol === 'http:' || parsed.protocol === 'https:')
        && !parsed.username
        && !parsed.password;
    } catch (_) {
      return false;
    }
  }

  const SEND_COMMAND_MAP = {
    'window-minimize': 'window_minimize',
    'window-maximize': 'window_maximize',
    'window-close': 'window_close'
  };

  const INVOKE_COMMAND_MAP = {
    'window-is-maximized': () => tauriInvoke('window_is_maximized'),
    'adblock-get-stats': () => tauriInvoke('adblock_get_stats'),
    'adblock-get-log': () => tauriInvoke('adblock_get_log'),
    'adblock-toggle': (enabled) => tauriInvoke('adblock_toggle', { enabled: Boolean(enabled) }),
    'adblock-reset-stats': () => tauriInvoke('adblock_reset_stats'),
    'show-confirm': (message) => tauriInvoke('show_confirm', { message: String(message || '') }),
    'app-get-api-config': () => tauriInvoke('app_get_api_config'),
    'app-get-startup-settings': () => tauriInvoke('app_get_startup_settings'),
    'app-set-startup-settings': (enabled) => tauriInvoke('app_set_startup_settings', { enabled: Boolean(enabled) }),
    'app-get-close-behavior': () => tauriInvoke('app_get_close_behavior'),
    'app-set-close-behavior': (value) => tauriInvoke('app_set_close_behavior', { value: String(value || 'ask') }),
    'manga-save-archive': (request) => tauriInvoke('manga_save_archive', {
      request: {
        series: String(request?.series || ''),
        fileName: String(request?.fileName || ''),
        data: request?.data instanceof Uint8Array ? Array.from(request.data) : Array.from(request?.data || [])
      }
    }),
    'manga-download-chapter-offline': (request) => tauriInvoke('manga_download_chapter_offline', {
      request: {
        chapterId: String(request?.chapterId || ''),
        source: String(request?.source || 'mangadex'),
        quality: String(request?.quality || 'data'),
        series: String(request?.series || ''),
        chapter: String(request?.chapter || '')
      }
    }),
    'manga-list-offline-chapters': (request) => tauriInvoke('manga_list_offline_chapters', {
      request: { series: String(request?.series || '') }
    }),
    'manga-read-offline-chapter': (request) => tauriInvoke('manga_read_offline_chapter', {
      request: {
        series: String(request?.series || ''),
        chapter: String(request?.chapter || ''),
        offset: typeof request?.offset === 'number' ? request.offset : undefined,
        limit: typeof request?.limit === 'number' ? request.limit : undefined
      }
    }),
    'manga-open-folder': () => tauriInvoke('manga_open_folder'),
    'player-open': (request) => tauriInvoke('player_open', { request: request || {} }),
    'player-attach': (request) => tauriInvoke('player_attach', { request: request || {} }),
    'player-reposition': (payload) => tauriInvoke('player_reposition', { bounds: payload?.bounds || payload }),
    'player-detach': () => tauriInvoke('player_detach')
  };

  // Marca `.titlebar` con `data-tauri-drag-region` una sola vez y desconecta el observer para no penalizar FPS.
  function applyDragRegions() {
    if (!document || !document.querySelectorAll) return false;
    const bars = document.querySelectorAll('.titlebar');
    if (bars.length === 0) return false;
    bars.forEach(function (el) {
      if (!el.hasAttribute('data-tauri-drag-region')) {
        el.setAttribute('data-tauri-drag-region', '');
      }
      el.querySelectorAll('button, a, input, select, textarea, .no-drag, .no-drag *').forEach(function (child) {
        if (child.hasAttribute('data-tauri-drag-region')) {
          child.removeAttribute('data-tauri-drag-region');
        }
      });
    });
    return true;
  }

  if (typeof MutationObserver === 'function') {
    const startObserver = function () {
      let timer = null;
      const runNow = function () {
        applyDragRegions();
      };
      runNow();
      if (!document.documentElement) return;
      const obs = new MutationObserver(function () {
        if (timer) return;
        timer = setTimeout(function () {
          timer = null;
          runNow();
        }, 50);
      });
      obs.observe(document.documentElement, { childList: true, subtree: true });
      // Both TitleBar and Topbar mount during initial bootstrap; disconnect cleanly afterwards.
      setTimeout(function () {
        runNow();
        obs.disconnect();
      }, 4000);
    };
    if (document.readyState === 'loading') {
      document.addEventListener('DOMContentLoaded', startObserver, { once: true });
    } else {
      startObserver();
    }
  }

  window.electronAPI = {
    minimize: () => { void tauriInvoke('window_minimize'); },
    maximize: () => { void tauriInvoke('window_maximize'); },
    close: () => { void tauriInvoke('window_close'); },
    isMaximized: () => tauriInvoke('window_is_maximized'),

    confirm: (msg) => tauriInvoke('show_confirm', { message: String(msg || '') }),

    startup: {
      get: () => tauriInvoke('app_get_startup_settings'),
      set: (enabled) => tauriInvoke('app_set_startup_settings', { enabled: Boolean(enabled) })
    },

    closeBehavior: {
      get: () => tauriInvoke('app_get_close_behavior'),
      set: (value) => tauriInvoke('app_set_close_behavior', { value: String(value || 'ask') })
    },

    manga: {
      saveArchive: (request) => INVOKE_COMMAND_MAP['manga-save-archive'](request),
      downloadChapterOffline: (request) => INVOKE_COMMAND_MAP['manga-download-chapter-offline'](request),
      listOfflineChapters: (request) => INVOKE_COMMAND_MAP['manga-list-offline-chapters'](request),
      readChapter: (request) => INVOKE_COMMAND_MAP['manga-read-offline-chapter'](request),
      openFolder: () => tauriInvoke('manga_open_folder')
    },

    backend: {
      getConfig: () => tauriInvoke('app_get_api_config')
    },

    player: {
      open: (request) => tauriInvoke('player_open', { request: request || {} }),
      attach: (request) => tauriInvoke('player_attach', { request: request || {} }),
      reposition: (bounds) => tauriInvoke('player_reposition', { bounds }),
      detach: () => tauriInvoke('player_detach')
    },

    openExternal: (url) => {
      if (isSafeExternalUrl(url)) {
        void tauriInvoke('shell_open_external', { url });
      } else {
        console.warn('[TauriBridge] URL externa rechazada (protocolo no permitido):', String(url || '').slice(0, 100));
      }
    },

    openPath: (pathStr) => {
      if (isSafeFileExtension(pathStr)) {
        void tauriInvoke('shell_open_path', { filePath: pathStr });
      } else {
        console.warn('[TauriBridge] Apertura de archivo rechazada (extensión peligrosa):', String(pathStr || '').slice(0, 100));
      }
    },

    showItemInFolder: (pathStr) => {
      if (isSafeFileExtension(pathStr)) {
        void tauriInvoke('shell_show_item', { filePath: pathStr });
      } else {
        console.warn('[TauriBridge] showItemInFolder rechazado (extensión peligrosa):', String(pathStr || '').slice(0, 100));
      }
    },

    send: (channel, ...args) => {
      const cmd = SEND_COMMAND_MAP[channel];
      if (cmd) {
        void tauriInvoke(cmd, args[0] || {});
      } else {
        console.warn('[TauriBridge] Canal IPC no permitido:', channel);
      }
    },

    invoke: (channel, ...args) => {
      const handler = INVOKE_COMMAND_MAP[channel];
      if (handler) {
        return handler(...args);
      }
      console.warn('[TauriBridge] Canal IPC invoke no permitido:', channel);
      return Promise.reject(new Error(`Canal '${channel}' no permitido.`));
    },

    adblock: {
      getStats: () => tauriInvoke('adblock_get_stats'),
      getLog: () => tauriInvoke('adblock_get_log'),
      toggle: (enabled) => tauriInvoke('adblock_toggle', { enabled: Boolean(enabled) }),
      resetStats: () => tauriInvoke('adblock_reset_stats')
    }
  };
})();

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '..');
const backendBin = path.join(repoRoot, 'rust', 'target', 'release', 'maplevault-backend');

const TEST_DIR = '/tmp/mv-libretranslate-live-test';
const DB_PATH = path.join(TEST_DIR, 'database.sqlite');
const BACKEND_PORT = 5095;
const LT_PORT = 5091;
const BASE_URL = `http://127.0.0.1:${BACKEND_PORT}`;
const LT_URL = `http://localhost:${LT_PORT}`;
const API_TOKEN = 'test-libretranslate-live-token';
const KEEP_DIR = process.argv.includes('--keep');

const SERIES_QUERIES = [
  'Kyouran Reijou Nia Liston',
  'Sousou no Frieren',
  'Dark Gathering',
  'Ishura',
  'Runway de Waratte',
];

function assert(cond, msg) {
  if (!cond) {
    throw new Error(`ASSERTION FAILED: ${msg}`);
  }
}

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

function checkPortOpen(port, host = '127.0.0.1', timeoutMs = 400) {
  return new Promise((resolve) => {
    const socket = new net.Socket();
    let settled = false;
    const finish = (open) => {
      if (settled) return;
      settled = true;
      socket.destroy();
      resolve(open);
    };
    socket.setTimeout(timeoutMs);
    socket.once('connect', () => finish(true));
    socket.once('timeout', () => finish(false));
    socket.once('error', () => finish(false));
    socket.connect(port, host);
  });
}

async function apiFetch(endpoint, opts = {}) {
  const url = `${BASE_URL}${endpoint}`;
  const headers = {
    'x-maplevault-token': API_TOKEN,
    ...(opts.body ? { 'content-type': 'application/json' } : {}),
    ...(opts.headers || {}),
  };
  const t0 = performance.now();
  const res = await fetch(url, {
    ...opts,
    headers,
    body: opts.body ? JSON.stringify(opts.body) : undefined,
  });
  const ms = Math.round(performance.now() - t0);
  const text = await res.text();
  let json = null;
  try {
    json = text ? JSON.parse(text) : null;
  } catch {
    json = { raw: text };
  }
  return { status: res.status, ok: res.ok, json, ms };
}

function startBackend() {
  const proc = spawn(backendBin, [], {
    env: {
      ...process.env,
      PORT: String(BACKEND_PORT),
      MAPLEVAULT_HOST: '127.0.0.1',
      MAPLEVAULT_API_TOKEN: API_TOKEN,
      DATABASE_PATH: DB_PATH,
      MAPLEVAULT_DATA_DIR: TEST_DIR,
      LIBRETRANSLATE_URL: LT_URL,
      LIBRETRANSLATE_ENABLED: 'true',
      LIBRETRANSLATE_TIMEOUT_MS: '15000',
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let stderr = '';
  proc.stderr.on('data', (d) => {
    stderr += d.toString();
    if (stderr.length > 4000) stderr = stderr.slice(-4000);
  });
  proc.stdout.on('data', () => {});
  return { proc, getStderr: () => stderr };
}

async function waitForHealth(timeoutMs = 5000) {
  const t0 = performance.now();
  while (performance.now() - t0 < timeoutMs) {
    try {
      const res = await fetch(`${BASE_URL}/health`);
      if (res.ok) return Math.round(performance.now() - t0);
    } catch {
      // retry
    }
    await sleep(100);
  }
  throw new Error(`Backend did not respond on /health within ${timeoutMs}ms`);
}

async function stopBackend(proc) {
  if (!proc || proc.exitCode !== null) return;
  const exited = new Promise((resolve) => proc.once('exit', resolve));
  proc.kill('SIGTERM');
  const timer = setTimeout(() => {
    if (proc.exitCode === null) proc.kill('SIGKILL');
  }, 6000);
  await exited;
  clearTimeout(timer);
}

function looksSpanish(text) {
  const padded = ` ${String(text || '').toLowerCase().replace(/[^a-záéíóúüñ]/g, ' ')} `;
  const markers = [' el ', ' la ', ' los ', ' las ', ' una ', ' un ', ' que ', ' para ', ' con ', ' por ', ' del ', ' sus ', ' es ', ' su ', ' en '];
  let hits = 0;
  for (const m of markers) {
    if (padded.includes(m)) hits += 1;
  }
  return hits >= 2;
}

function snippet(text, max = 140) {
  const clean = String(text || '').replace(/\s+/g, ' ').trim();
  return clean.length > max ? `${clean.slice(0, max)}...` : clean;
}

async function main() {
  assert(fs.existsSync(backendBin), `Missing release binary: ${backendBin}`);
  assert(!(await checkPortOpen(LT_PORT)), `Port ${LT_PORT} is already in use; aborting to avoid conflict`);
  assert(!(await checkPortOpen(BACKEND_PORT)), `Port ${BACKEND_PORT} is already in use; aborting to avoid conflict`);

  if (fs.existsSync(TEST_DIR)) {
    // Keep clean slate for DB, reuse venv if present only if --reuse-venv passed
    if (!process.argv.includes('--reuse-venv')) {
      fs.rmSync(TEST_DIR, { recursive: true, force: true });
    } else if (fs.existsSync(DB_PATH)) {
      fs.rmSync(DB_PATH, { force: true });
    }
  }
  fs.mkdirSync(TEST_DIR, { recursive: true });

  console.log('=== [1] Non-blocking startup check (LibreTranslate not installed) ===');
  let backend = startBackend();
  try {
    const bootMs = await waitForHealth(5000);
    console.log(`Health OK in ${bootMs} ms`);
    assert(bootMs < 3000, `Expected non-blocking boot <3000ms, got ${bootMs}ms`);

    const initStatus = await apiFetch('/translation/status');
    console.log('Initial /translation/status:', initStatus.json);
    assert(initStatus.ok, `/translation/status failed: ${initStatus.status}`);
    assert(
      initStatus.json.state === 'unavailable' || initStatus.json.state === 'starting',
      `Unexpected initial state: ${initStatus.json.state}`
    );

    if (initStatus.json.state !== 'running' && initStatus.json.state !== 'already_running') {
      console.log('\n=== [2] Running POST /translation/install ===');
      const installStart = performance.now();
      const startRes = await apiFetch('/translation/install', { method: 'POST' });
      console.log('POST /translation/install ->', startRes.json);
      assert(startRes.ok, `POST /translation/install failed: ${startRes.status}`);
      assert(
        ['installing', 'verifying', 'success'].includes(startRes.json.state),
        `Unexpected install start state: ${JSON.stringify(startRes.json)}`
      );

      let lastMsg = '';
      let finalInstall = startRes.json;
      const deadline = Date.now() + 8 * 60 * 1000;
      while (['installing', 'verifying'].includes(finalInstall.state)) {
        if (Date.now() > deadline) {
          throw new Error(`Install timed out. Last output:\n${finalInstall.output || ''}`);
        }
        await sleep(2000);
        const poll = await apiFetch('/translation/install/status');
        assert(poll.ok, `GET /translation/install/status failed: ${poll.status}`);
        finalInstall = poll.json;
        const msgKey = `${finalInstall.state}:${finalInstall.message || ''}`;
        if (msgKey !== lastMsg) {
          const sec = Math.round((performance.now() - installStart) / 1000);
          console.log(`  [${sec}s] ${msgKey}`);
          lastMsg = msgKey;
        }
      }
      const installSec = ((performance.now() - installStart) / 1000).toFixed(1);
      if (finalInstall.state !== 'success') {
        console.error('Install FAILED output:\n', finalInstall.output);
        throw new Error(`Install failed (${finalInstall.state}): ${finalInstall.message}`);
      }
      console.log(`Install SUCCESS in ${installSec}s: ${finalInstall.message}`);
    }

    const readyStatus = await apiFetch('/translation/status');
    console.log('\nReady /translation/status:', readyStatus.json);
    assert(
      ['running', 'already_running'].includes(readyStatus.json.state),
      `Expected running/already_running after install, got ${JSON.stringify(readyStatus.json)}`
    );

    console.log('\n=== [3] Real AniList Anime Translation & SQLite Cache ===');
    const animeResults = [];
    for (const q of SERIES_QUERIES) {
      const searchRes = await apiFetch(`/search?q=${encodeURIComponent(q)}`);
      assert(searchRes.ok && Array.isArray(searchRes.json) && searchRes.json.length > 0, `AniList search failed for ${q}`);
      const candidate = searchRes.json.find((item) => {
        const orig = item.synopsis_original || item.synopsis || '';
        return orig.trim().length >= 80;
      });
      assert(candidate, `No AniList candidate with >=80 char synopsis for ${q}`);

      const originalEnglish = candidate.synopsis_original || candidate.synopsis;
      const importPayload = {
        source: candidate.source || 'anilist',
        external_id: candidate.external_id,
        title: candidate.title,
        title_romaji: candidate.title_romaji,
        title_english: candidate.title_english,
        type: candidate.type,
        year: candidate.year,
        season: candidate.season,
        episodes: candidate.episodes,
        status: candidate.status,
        score: candidate.score,
        synopsis: originalEnglish,
        genres: candidate.genres || [],
        cover_image: candidate.cover_image,
      };
      const importRes = await apiFetch('/anime/import', { method: 'POST', body: importPayload });
      assert(importRes.ok, `POST /anime/import failed for ${q}: ${JSON.stringify(importRes.json)}`);
      const localId = importRes.json.id || importRes.json.anime?.id;
      assert(localId, `Missing local id from import for ${q}: ${JSON.stringify(importRes.json)}`);

      // First read: cold local translation
      const first = await apiFetch(`/anime/${localId}`);
      assert(first.ok, `GET /anime/${localId} (1st) failed: ${first.status}`);
      const a1 = first.json;
      assert(a1.translation?.synopsisTranslated === true, `Expected translated=true for ${q}, got ${JSON.stringify(a1.translation)}`);
      assert(a1.translation?.synopsisStatus === 'translated', `Expected status='translated' for ${q}, got ${JSON.stringify(a1.translation)}`);
      assert(a1.synopsis_original === originalEnglish, `synopsis_original altered for ${q}`);
      assert(a1.synopsis !== a1.synopsis_original, `Translated synopsis matches original for ${q}`);
      assert(looksSpanish(a1.synopsis), `Translated synopsis does not look Spanish for ${q}: ${snippet(a1.synopsis)}`);
      assert(Array.isArray(a1.genres_es) && a1.genres_es.length > 0, `Missing genres_es for ${q}`);

      // Second read: SQLite cache hit
      const second = await apiFetch(`/anime/${localId}`);
      assert(second.ok, `GET /anime/${localId} (2nd) failed: ${second.status}`);
      const a2 = second.json;
      assert(a2.translation?.synopsisCached === true, `Expected cached=true for ${q}, got ${JSON.stringify(a2.translation)}`);
      assert(a2.translation?.synopsisStatus === 'cached', `Expected status='cached' for ${q}, got ${JSON.stringify(a2.translation)}`);
      assert(a2.synopsis === a1.synopsis, `Cached synopsis mismatch for ${q}`);

      animeResults.push({
        title: a1.title,
        localId,
        firstMs: first.ms,
        secondMs: second.ms,
        genres_es: a1.genres_es,
        status_label_es: a1.status_label_es,
        en: snippet(a1.synopsis_original, 130),
        es: snippet(a1.synopsis, 130),
      });
      console.log(`  PASS ${a1.title} (id=${localId}) | 1st=${first.ms}ms [translated] | 2nd=${second.ms}ms [cached]`);
      console.log(`    EN: ${snippet(a1.synopsis_original, 130)}`);
      console.log(`    ES: ${snippet(a1.synopsis, 130)}`);
      console.log(`    Genres ES: ${a1.genres_es.join(', ')} | Status ES: ${a1.status_label_es}`);
    }

    console.log('\n=== [4] Real MangaDex Manga Synopsis Translation & Cache ===');
    const mangaSearch = await apiFetch('/manga/online/search?q=Frieren&source=mangadex');
    assert(mangaSearch.ok && Array.isArray(mangaSearch.json?.results) && mangaSearch.json.results.length > 0, 'MangaDex search returned no results');
    let mangaPicked = null;
    for (const item of mangaSearch.json.results.slice(0, 5)) {
      const detail1 = await apiFetch(`/manga/online/${encodeURIComponent(item.id)}/details?source=mangadex`);
      const m = detail1.json?.manga;
      if (detail1.ok && m?.synopsis_original && m.synopsis_original.length >= 60 && m.translation?.status !== 'spanish_source') {
        mangaPicked = { item, detail1, m };
        break;
      }
    }
    assert(mangaPicked, 'No MangaDex manga with >=60 char English synopsis found');
    const m1 = mangaPicked.m;
    console.log(`  Manga: ${m1.title} (${mangaPicked.item.id}) | 1st=${mangaPicked.detail1.ms}ms | translation=${JSON.stringify(m1.translation)}`);
    assert(m1.translation?.translated === true, `Expected manga translated=true, got ${JSON.stringify(m1.translation)}`);
    assert(m1.synopsis !== m1.synopsis_original, 'Manga synopsis was not translated');
    assert(looksSpanish(m1.synopsis), `Manga synopsis does not look Spanish: ${snippet(m1.synopsis)}`);

    const detail2 = await apiFetch(`/manga/online/${encodeURIComponent(mangaPicked.item.id)}/details?source=mangadex`);
    assert(detail2.ok, 'Manga details 2nd call failed');
    const m2 = detail2.json?.manga;
    assert(m2?.translation?.cached === true && m2?.translation?.status === 'cached', `Expected manga cached=true, got ${JSON.stringify(m2?.translation)}`);
    console.log(`  PASS ${m1.title} | 1st=${mangaPicked.detail1.ms}ms [${m1.translation.status}] | 2nd=${detail2.ms}ms [${m2.translation.status}]`);
    console.log(`    EN: ${snippet(m1.synopsis_original, 130)}`);
    console.log(`    ES: ${snippet(m1.synopsis, 130)}`);

    console.log('\n=== [5] Clean Shutdown (Zero Orphan Processes) ===');
    await stopBackend(backend.proc);
    backend = null;
    await sleep(1500);
    const portAfterStop = await checkPortOpen(LT_PORT);
    assert(!portAfterStop, `LibreTranslate is STILL listening on port ${LT_PORT} after backend SIGTERM!`);
    console.log(`  PASS Port ${LT_PORT} closed cleanly after backend SIGTERM.`);

    console.log('\n=== [6] Restart Auto-Start (Non-blocking Boot + Automatic Launch) ===');
    backend = startBackend();
    const rebootMs = await waitForHealth(5000);
    console.log(`  Health OK on restart in ${rebootMs} ms`);
    assert(rebootMs < 3000, `Expected non-blocking restart <3000ms, got ${rebootMs}ms`);

    let autoStatus = null;
    const autoDeadline = Date.now() + 60_000;
    while (Date.now() < autoDeadline) {
      const res = await apiFetch('/translation/status');
      autoStatus = res.json;
      if (autoStatus.state === 'running' || autoStatus.state === 'already_running') {
        break;
      }
      await sleep(1000);
    }
    console.log('  Auto-start /translation/status:', autoStatus);
    assert(
      autoStatus && (autoStatus.state === 'running' || autoStatus.state === 'already_running'),
      `Auto-start did not reach running state: ${JSON.stringify(autoStatus)}`
    );

    await stopBackend(backend.proc);
    backend = null;
    await sleep(1500);
    assert(!(await checkPortOpen(LT_PORT)), `LibreTranslate leaked on port ${LT_PORT} after second SIGTERM!`);
    console.log(`  PASS Second shutdown closed port ${LT_PORT} cleanly.`);

    console.log('\n=== SUMMARY: ALL CHECKS PASSED ===');
    console.log(`Anime verified: ${animeResults.length}/5`);
    console.log(`Manga verified: 1/1 (${m1.title})`);
    console.log(`Shutdown & auto-start verified: YES`);
  } finally {
    if (backend) {
      await stopBackend(backend.proc);
    }
    if (!KEEP_DIR && fs.existsSync(TEST_DIR)) {
      fs.rmSync(TEST_DIR, { recursive: true, force: true });
      console.log(`Cleaned up ${TEST_DIR}`);
    }
  }
}

main().catch((err) => {
  console.error('\nERROR:', err);
  process.exit(1);
});

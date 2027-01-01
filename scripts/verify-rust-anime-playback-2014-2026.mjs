import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '..');
const backendBin = path.join(repoRoot, 'rust', 'target', 'release', 'maplevault-backend');

const TEST_DIR = '/tmp/mv-anime-playback-audit';
const DB_PATH = path.join(TEST_DIR, 'database.sqlite');
const PORT = 5097;
const BASE_URL = `http://127.0.0.1:${PORT}`;
const API_TOKEN = 'anime-playback-audit-token';

const YEARS = Array.from({ length: 13 }, (_, i) => 2014 + i); // 2014..2026
const PER_YEAR = 2; // 26 random non-famous series across all 13 years
const AD_HOSTS = ['doubleclick.net', 'googlesyndication.com', 'popads.net', 'popcash.net', 'exoclick.com', 'propellerads.com', 'adsterra.com', 'gn1r5n.org', 'myvidplay.com', 'mixdroop.bz', 'luluvdoo.com', 'vgfplay.com', 'filelions.top', 'dooodster.com'];
const PROVIDERS = ['animeav1', 'monoschinos', 'latanime', 'tioanime', 'jkanime'];

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function pickRandom(arr, count) {
  const copy = [...arr];
  const out = [];
  while (copy.length > 0 && out.length < count) {
    const idx = Math.floor(Math.random() * copy.length);
    out.push(copy.splice(idx, 1)[0]);
  }
  return out;
}

async function fetchMidTierRandomAnimeForYear(year) {
  // Explicitly skip top 50 famous titles (pages 1-2) and sample mid-tier pages (3-5)
  const page = 3 + Math.floor(Math.random() * 3);
  const query = `
    query ($year: Int, $page: Int) {
      Page(page: $page, perPage: 25) {
        media(seasonYear: $year, type: ANIME, format_in: [TV], isAdult: false, sort: [POPULARITY_DESC]) {
          id
          title { romaji english userPreferred }
          seasonYear
          season
          episodes
          status
          format
          averageScore
          popularity
          genres
          description(asHtml: false)
          coverImage { large }
        }
      }
    }
  `;
  const res = await fetch('https://graphql.anilist.co', {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json' },
    body: JSON.stringify({ query, variables: { year, page } }),
  });
  if (!res.ok) throw new Error(`AniList HTTP ${res.status} for year ${year}`);
  const data = await res.json();
  const list = (data?.data?.Page?.media || []).filter((m) => m.episodes >= 1 && m.status !== 'NOT_YET_RELEASED');
  return pickRandom(list, PER_YEAR);
}

async function apiFetch(endpoint, opts = {}) {
  const res = await fetch(`${BASE_URL}${endpoint}`, {
    ...opts,
    headers: {
      'x-maplevault-token': API_TOKEN,
      ...(opts.body ? { 'content-type': 'application/json' } : {}),
    },
    body: opts.body ? JSON.stringify(opts.body) : undefined,
  });
  const text = await res.text();
  let json = null;
  try { json = text ? JSON.parse(text) : null; } catch { json = null; }
  return { status: res.status, ok: res.ok, json };
}

function flattenServers(data) {
  if (!data) return [];
  if (Array.isArray(data)) return data;
  const out = [];
  for (const [variant, list] of Object.entries(data)) {
    if (Array.isArray(list)) {
      for (const s of list) out.push({ ...s, variant });
    }
  }
  return out;
}

async function probeEmbed(server) {
  const url = server?.url || '';
  if (!url) return { ok: false, reason: 'missing_url' };
  const lower = url.toLowerCase();
  if (AD_HOSTS.some((h) => lower.includes(h))) {
    return { ok: false, reason: 'blocked_or_ad_host', url };
  }
  try {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 5000);
    const res = await fetch(url, {
      method: 'GET',
      redirect: 'follow',
      signal: controller.signal,
      headers: {
        'user-agent': 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36',
        ...(server.referer ? { referer: server.referer } : {}),
      },
    });
    clearTimeout(timer);
    const body = (await res.text()).slice(0, 6000);
    const dead = /file was deleted|video not found|not found|404 not found|has been removed|unavailable/i.test(body);
    return { ok: res.status >= 200 && res.status < 400 && !dead, status: res.status, dead, len: body.length };
  } catch (err) {
    return { ok: false, reason: err.name === 'AbortError' ? 'timeout' : err.message };
  }
}

async function waitHealth() {
  for (let i = 0; i < 60; i++) {
    try {
      const r = await fetch(`${BASE_URL}/health`);
      if (r.ok) return;
    } catch { /* retry */ }
    await sleep(100);
  }
  throw new Error('Backend failed health check');
}

async function main() {
  fs.rmSync(TEST_DIR, { recursive: true, force: true });
  fs.mkdirSync(TEST_DIR, { recursive: true });
  fs.writeFileSync(
    path.join(TEST_DIR, 'settings.json'),
    JSON.stringify({ theme: 'ember', language: 'es', closeBehavior: 'minimize', translation: { enabled: false, autoStart: false, provider: 'libretranslate', url: 'http://localhost:5001', apiKey: '', timeoutMs: 5000, cacheEnabled: true, translateSynopsis: false, translateGenres: true, translateStatuses: true } })
  );

  const backend = spawn(backendBin, [], {
    env: {
      ...process.env,
      PORT: String(PORT),
      MAPLEVAULT_HOST: '127.0.0.1',
      MAPLEVAULT_API_TOKEN: API_TOKEN,
      DATABASE_PATH: DB_PATH,
      MAPLEVAULT_DATA_DIR: TEST_DIR,
      LIBRETRANSLATE_ENABLED: 'false',
    },
    stdio: ['ignore', 'ignore', 'pipe'],
  });

  const summary = [];
  const hostStats = {};
  const sampleEmbeds = [];
  let cacheCheck = null;

  try {
    await waitHealth();
    console.log(`=== Random Non-Famous Anime Playback Audit (2014–2026, ${PER_YEAR}/year) ===\n`);

    for (const year of YEARS) {
      let candidates;
      try {
        candidates = await fetchMidTierRandomAnimeForYear(year);
      } catch (err) {
        console.log(`[${year}] AniList error: ${err.message}`);
        continue;
      }
      await sleep(350);

      for (const m of candidates) {
        const title = m.title.userPreferred || m.title.romaji || m.title.english;
        const imp = await apiFetch('/anime/import', {
          method: 'POST',
          body: {
            source: 'AniList',
            external_id: m.id,
            title,
            title_romaji: m.title.romaji,
            title_english: m.title.english,
            year: m.seasonYear || year,
            season: (m.season || 'WINTER').toLowerCase(),
            episodes: m.episodes,
            status: m.status === 'RELEASING' ? 'airing' : 'finished',
            type: 'tv',
            score: m.averageScore ? m.averageScore / 10 : null,
            popularity: m.popularity || 0,
            genres: m.genres || [],
            synopsis: m.description || '',
            cover_image: m.coverImage?.large || '',
          },
        });
        const localId = imp.json?.id;
        if (!localId) {
          summary.push({ year, title, matched: false, reason: 'import_failed' });
          continue;
        }

        let matchedProvider = null;
        let episodes = [];
        for (const prov of PROVIDERS) {
          let epRes;
          if (prov === 'animeav1') epRes = await apiFetch(`/anime/${localId}/episodes`);
          else if (prov === 'tioanime') epRes = await apiFetch(`/tioanime/${localId}/episodes`);
          else if (prov === 'jkanime') epRes = await apiFetch(`/jkanime/${localId}/episodes`);
          else epRes = await apiFetch(`/episode-sources/${prov}/anime/${localId}/episodes`);
          if (epRes.ok && Array.isArray(epRes.json?.episodes) && epRes.json.episodes.length > 0) {
            matchedProvider = prov;
            episodes = epRes.json.episodes;
            break;
          }
        }

        if (!matchedProvider) {
          console.log(`  [${year}] MISS  ${title} (pop=${m.popularity}) — no verified Spanish source`);
          summary.push({ year, title, pop: m.popularity, matched: false, playable: false });
          continue;
        }

        // Fetch servers for Episode 1
        const epNum = episodes[0].number;
        let srvRes;
        if (matchedProvider === 'animeav1') srvRes = await apiFetch(`/anime/${localId}/episodes/${epNum}`);
        else if (matchedProvider === 'tioanime') srvRes = await apiFetch(`/tioanime/${localId}/episodes/${epNum}/servers`);
        else if (matchedProvider === 'jkanime') srvRes = await apiFetch(`/jkanime/${localId}/episodes/${epNum}/servers`);
        else srvRes = await apiFetch(`/episode-sources/${matchedProvider}/anime/${localId}/episodes/${epNum}/servers`);

        // Verify server embed cache hit speed on the first matched series
        if (!cacheCheck) {
          const t0 = performance.now();
          let srvRes2;
          if (matchedProvider === 'animeav1') srvRes2 = await apiFetch(`/anime/${localId}/episodes/${epNum}`);
          else if (matchedProvider === 'tioanime') srvRes2 = await apiFetch(`/tioanime/${localId}/episodes/${epNum}/servers`);
          else if (matchedProvider === 'jkanime') srvRes2 = await apiFetch(`/jkanime/${localId}/episodes/${epNum}/servers`);
          else srvRes2 = await apiFetch(`/episode-sources/${matchedProvider}/anime/${localId}/episodes/${epNum}/servers`);
          const ms = Math.round(performance.now() - t0);
          cacheCheck = { provider: matchedProvider, title, ok: srvRes2.ok, ms };
          console.log(`    [CACHE CHECK] 2nd server fetch for ${title} (${matchedProvider}): ${ms} ms`);
        }

        const servers = flattenServers(srvRes.json);
        let adLeaks = 0;
        let liveOk = 0;
        const checkedServers = [];
        for (const s of servers.slice(0, 4)) {
          const probe = await probeEmbed(s);
          let host = 'invalid';
          try { host = new URL(s.url).hostname; } catch { /* ignore */ }
          hostStats[host] = hostStats[host] || { ok: 0, fail: 0, name: s.server };
          if (probe.reason === 'blocked_or_ad_host') adLeaks += 1;
          if (probe.ok) {
            liveOk += 1;
            hostStats[host].ok += 1;
            if (sampleEmbeds.length < 3 && !sampleEmbeds.some((e) => e.server === s.server)) {
              sampleEmbeds.push({ title, server: s.server, url: s.url, referer: s.referer });
            }
          } else {
            hostStats[host].fail += 1;
          }
          checkedServers.push(`${s.server}(${s.playbackMode}:${probe.ok ? 'OK' : probe.status || probe.reason})`);
        }

        const tag = liveOk > 0 && adLeaks === 0 ? 'PLAY' : servers.length > 0 ? 'WARN' : 'NO_SRV';
        console.log(`  [${year}] ${tag.padEnd(6)} ${title} (pop=${m.popularity}) -> ${matchedProvider}(${episodes.length}ep) | ${checkedServers.join(', ')}`);
        summary.push({
          year,
          title,
          pop: m.popularity,
          matched: true,
          provider: matchedProvider,
          epCount: episodes.length,
          serverCount: servers.length,
          liveOk,
          adLeaks,
        });
        await sleep(300);
      }
    }

    const total = summary.length;
    const matched = summary.filter((s) => s.matched).length;
    const withServers = summary.filter((s) => s.serverCount > 0).length;
    const withLiveOk = summary.filter((s) => s.liveOk > 0).length;
    const withAdLeaks = summary.filter((s) => s.adLeaks > 0).length;

    console.log('\n=== SUMMARY ===');
    console.log(`Total random non-famous series tested: ${total}`);
    console.log(`Matched in Spanish sources:            ${matched}/${total} (${((matched / Math.max(total, 1)) * 100).toFixed(1)}%)`);
    console.log(`With extracted servers:                ${withServers}/${total} (${((withServers / Math.max(total, 1)) * 100).toFixed(1)}%)`);
    console.log(`With >=1 live HTTP-valid embed:        ${withLiveOk}/${total} (${((withLiveOk / Math.max(total, 1)) * 100).toFixed(1)}%)`);
    console.log(`Blocked/ad host leaks:                 ${withAdLeaks}`);
    console.log('\nTop server host health:');
    Object.entries(hostStats)
      .sort((a, b) => (b[1].ok + b[1].fail) - (a[1].ok + a[1].fail))
      .slice(0, 15)
      .forEach(([host, st]) => console.log(`  ${host.padEnd(32)} (${st.name}): ${st.ok} OK / ${st.fail} FAIL`));

    // Probe 3 sampled real embeds in headless Chrome with popup guard mirroring WebKitGTK/WebView2
    if (sampleEmbeds.length > 0) {
      console.log('\n=== Headless Chrome Embed Popup-Guard Check (3 sampled servers) ===');
      const browser = await chromium.launch({
        executablePath: '/usr/bin/google-chrome',
        headless: true,
        args: ['--no-sandbox', '--disable-dev-shm-usage'],
      });
      let escapedPopups = 0;
      try {
        for (const emb of sampleEmbeds) {
          const ctx = await browser.newContext({
            userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36',
            extraHTTPHeaders: emb.referer ? { Referer: emb.referer } : undefined,
          });
          const page = await ctx.newPage();
          let blockedOpen = 0;
          await page.addInitScript(() => {
            window.__blockedPopups = 0;
            window.open = () => { window.__blockedPopups += 1; return null; };
          });
          page.on('popup', async (p) => { escapedPopups += 1; await p.close().catch(() => {}); });
          try {
            await page.goto(emb.url, { waitUntil: 'domcontentloaded', timeout: 8000 });
            await sleep(1200);
            blockedOpen = await page.evaluate(() => window.__blockedPopups || 0);
            console.log(`  ${emb.server} (${emb.title}): HTTP loaded, intercepted window.open=${blockedOpen}`);
          } catch (err) {
            console.log(`  ${emb.server} (${emb.title}): nav note=${err.message.split('\n')[0]}`);
          } finally {
            await ctx.close();
          }
        }
      } finally {
        await browser.close();
      }
      console.log(`  Escaped browser popups: ${escapedPopups}`);
      if (escapedPopups > 0) throw new Error(`Popups escaped: ${escapedPopups}`);
    }

    if (withAdLeaks > 0) {
      throw new Error(`Blocked/dead host leaks detected: ${withAdLeaks}`);
    }
    if (cacheCheck && cacheCheck.ms > 50) {
      throw new Error(`Server cache hit too slow: ${cacheCheck.ms}ms`);
    }

    fs.writeFileSync('/tmp/mv-anime-playback-report.json', JSON.stringify({ summary, hostStats, cacheCheck }, null, 2));
  } finally {
    backend.kill('SIGTERM');
    await sleep(300);
    if (fs.existsSync(TEST_DIR)) fs.rmSync(TEST_DIR, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error('\nERROR:', err);
  process.exit(1);
});

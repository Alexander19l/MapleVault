#!/usr/bin/env node
/**
 * Live random-series verification harness for MapleVault Rust anime episode providers.
 * Queries AniList for 15 varied/random anime (classic, mid-tier, seasonal, movie, sci-fi, slice-of-life, etc.),
 * imports them into an isolated SQLite DB under /tmp, and tests every active provider:
 *   animeav1, latanime, tioanime, jkanime, gogoanime, animepahe.
 * Writes JSON report to /tmp/mv-anime-sources-report.json.
 */
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { randomBytes } from 'node:crypto';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '..');
const backendBin = path.join(repoRoot, 'rust/target/release/maplevault-backend');
const altBackendBin = path.join(repoRoot, 'rust/target/debug/maplevault-backend');
const binary = fs.existsSync(backendBin) ? backendBin : altBackendBin;

const tmpDir = '/tmp/mv-anime-live-test';
fs.rmSync(tmpDir, { recursive: true, force: true });
fs.mkdirSync(tmpDir, { recursive: true });

const port = 18000 + Math.floor(Math.random() * 10000);
const token = randomBytes(24).toString('hex');
const baseUrl = `http://127.0.0.1:${port}`;

const PROVIDERS = [
  { id: 'animeav1', ep: (id) => `/anime/${id}/episodes`, srv: (id, n) => `/anime/${id}/episodes/${n}` },
  { id: 'latanime', ep: (id) => `/episode-sources/latanime/anime/${id}/episodes`, srv: (id, n) => `/episode-sources/latanime/anime/${id}/episodes/${n}/servers` },
  { id: 'tioanime', ep: (id) => `/tioanime/${id}/episodes`, srv: (id, n) => `/tioanime/${id}/episodes/${n}/servers` },
  { id: 'jkanime', ep: (id) => `/jkanime/${id}/episodes`, srv: (id, n) => `/jkanime/${id}/episodes/${n}/servers` },
  { id: 'gogoanime', ep: (id) => `/episode-sources/gogoanime/anime/${id}/episodes`, srv: (id, n) => `/episode-sources/gogoanime/anime/${id}/episodes/${n}/servers` },
  { id: 'animepahe', ep: (id) => `/episode-sources/animepahe/anime/${id}/episodes`, srv: (id, n) => `/episode-sources/animepahe/anime/${id}/episodes/${n}/servers` },
];

async function apiFetch(route, opts = {}, timeoutMs = 25000) {
  const ctrl = new AbortController();
  const t = setTimeout(() => ctrl.abort(), timeoutMs);
  try {
    const res = await fetch(`${baseUrl}${route}`, {
      ...opts,
      headers: {
        'Content-Type': 'application/json',
        'X-MapleVault-Token': token,
        ...(opts.headers || {}),
      },
      signal: ctrl.signal,
    });
    const text = await res.text();
    let data = null;
    try { data = JSON.parse(text); } catch { data = text; }
    return { status: res.status, ok: res.ok, data };
  } catch (e) {
    return { status: 0, ok: false, data: { error: e.message } };
  } finally {
    clearTimeout(t);
  }
}

async function fetchVariedSampleFromAniList() {
  // Varied pages across popularity brackets + genres + years (NOT just top 10!)
  const queries = [
    { page: 1, perPage: 3, sort: 'POPULARITY_DESC', genre: 'Slice of Life', year: 2023 },
    { page: 3, perPage: 3, sort: 'POPULARITY_DESC', genre: 'Sci-Fi', year: 2018 },
    { page: 4, perPage: 3, sort: 'POPULARITY_DESC', genre: 'Action', year: 2021 },
    { page: 6, perPage: 3, sort: 'POPULARITY_DESC', genre: 'Comedy', year: 2015 },
    { page: 2, perPage: 3, sort: 'SCORE_DESC', genre: 'Mystery', year: 2010 },
  ];
  const gql = `query($page: Int, $perPage: Int, $sort: [MediaSort], $genre: String, $year: Int) {
    Page(page: $page, perPage: $perPage) {
      media(type: ANIME, isAdult: false, format: TV, seasonYear: $year, genre: $genre, sort: $sort) {
        id idMal title { romaji english native }
        description(asHtml: false)
        seasonYear season status format episodes duration averageScore popularity
        coverImage { large } bannerImage
        studios(isMain: true) { nodes { name } }
        genres
      }
    }
  }`;
  const out = [];
  for (const vars of queries) {
    const res = await fetch('https://graphql.anilist.co', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ query: gql, variables: vars }),
    });
    const json = await res.json();
    const list = json?.data?.Page?.media || [];
    for (const m of list) {
      if (!out.some(x => x.external_id === m.id)) {
        out.push({
          external_id: m.id,
          mal_id: m.idMal || null,
          source: 'anilist',
          title: m.title.english || m.title.romaji || m.title.native,
          title_romaji: m.title.romaji,
          title_english: m.title.english,
          title_japanese: m.title.native,
          synopsis: m.description || '',
          year: m.seasonYear,
          season: m.season?.toLowerCase() || null,
          status: m.status === 'FINISHED' ? 'finished' : m.status === 'RELEASING' ? 'airing' : 'unknown',
          type: 'tv',
          episodes: m.episodes,
          duration: m.duration,
          score: m.averageScore ? m.averageScore / 10 : null,
          popularity: m.popularity,
          cover_image: m.coverImage?.large || null,
          banner_image: m.bannerImage || null,
          studio: m.studios?.nodes?.[0]?.name || null,
          genres: m.genres || [],
        });
      }
    }
    await new Promise(r => setTimeout(r, 350));
  }
  return out.slice(0, 15);
}

function countServers(data) {
  if (!data) return [];
  if (Array.isArray(data)) return data;
  const all = [];
  for (const [variant, list] of Object.entries(data)) {
    if (Array.isArray(list)) {
      for (const s of list) all.push({ variant, ...s });
    }
  }
  return all;
}

async function waitForHealth() {
  for (let i = 0; i < 40; i++) {
    try {
      const r = await fetch(`http://127.0.0.1:${port}/health`, { headers: { 'X-MapleVault-Token': token } });
      if (r.ok) return;
    } catch {}
    await new Promise(r => setTimeout(r, 250));
  }
  throw new Error('Backend did not start in time');
}

async function main() {
  console.log(`Starting Rust backend: ${binary} on port ${port}...`);
  const proc = spawn(binary, [], {
    env: {
      ...process.env,
      PORT: String(port),
      MAPLEVAULT_DATA_DIR: tmpDir,
      MAPLEVAULT_API_TOKEN: token,
      DATABASE_PATH: path.join(tmpDir, 'database.sqlite'),
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let logs = '';
  proc.stderr.on('data', d => { logs += d.toString(); });
  proc.stdout.on('data', d => { logs += d.toString(); });

  try {
    await waitForHealth();
    console.log('Backend ready. Fetching 15 varied/random anime from AniList...');
    const sample = await fetchVariedSampleFromAniList();
    console.log(`Fetched ${sample.length} varied anime.`);

    const imported = [];
    for (const item of sample) {
      const res = await apiFetch('/anime/import', { method: 'POST', body: JSON.stringify(item) });
      if (res.ok && res.data?.id) {
        imported.push({ ...item, localId: res.data.id });
      } else {
        console.warn('Import failed for', item.title, res.status, res.data);
      }
    }
    console.log(`Imported ${imported.length} anime into isolated test DB.`);

    const providerStats = {};
    for (const p of PROVIDERS) {
      providerStats[p.id] = { tested: 0, matched: 0, withEpisodes: 0, withServers: 0, totalLatencyMs: 0, sampleEmbeds: [] };
    }

    const matrix = [];
    for (const anime of imported) {
      const row = { id: anime.localId, title: anime.title, year: anime.year, romaji: anime.title_romaji, providers: {} };
      let anyPlayable = false;
      for (const p of PROVIDERS) {
        const st = providerStats[p.id];
        st.tested++;
        const t0 = Date.now();
        const epRes = await apiFetch(p.ep(anime.localId));
        const latencyMs = Date.now() - t0;
        st.totalLatencyMs += latencyMs;

        const eps = epRes.ok && Array.isArray(epRes.data?.episodes) ? epRes.data.episodes : [];
        if (epRes.ok) st.matched++;
        let servers = [];
        let srvStatus = null;
        if (eps.length > 0) {
          st.withEpisodes++;
          const firstNum = eps[0].number ?? 1;
          const srvRes = await apiFetch(p.srv(anime.localId, firstNum));
          srvStatus = srvRes.status;
          servers = srvRes.ok ? countServers(srvRes.data) : [];
          if (servers.length > 0) {
            st.withServers++;
            anyPlayable = true;
            if (st.sampleEmbeds.length < 2) {
              st.sampleEmbeds.push({
                anime: anime.title,
                ep: firstNum,
                server: servers[0].server,
                url: servers[0].url,
                playbackMode: servers[0].playbackMode,
                variant: servers[0].variant || 'SUB',
              });
            }
          }
        }
        row.providers[p.id] = {
          status: epRes.status,
          episodes: eps.length,
          srvStatus,
          servers: servers.length,
          latencyMs,
          firstServer: servers[0] ? { server: servers[0].server, url: servers[0].url, mode: servers[0].playbackMode } : null,
        };
      }
      row.anyPlayable = anyPlayable;
      matrix.push(row);
      const summary = PROVIDERS.map(p => {
        const r = row.providers[p.id];
        return `${p.id}:${r.episodes}ep/${r.servers}srv`;
      }).join(' | ');
      console.log(`[${anyPlayable ? 'OK' : 'MISS'}] ${anime.title} (${anime.year}) => ${summary}`);
    }

    const totalPlayable = matrix.filter(r => r.anyPlayable).length;
    const summaryStats = Object.fromEntries(
      Object.entries(providerStats).map(([k, v]) => [k, {
        ...v,
        avgLatencyMs: v.tested ? Math.round(v.totalLatencyMs / v.tested) : 0,
        epRate: `${v.withEpisodes}/${v.tested}`,
        srvRate: `${v.withServers}/${v.tested}`,
      }])
    );

    const report = {
      timestamp: new Date().toISOString(),
      totalAnime: imported.length,
      anyPlayable: totalPlayable,
      combinedCoveragePct: imported.length ? Math.round((totalPlayable / imported.length) * 100) : 0,
      providerStats: summaryStats,
      matrix,
    };

    fs.writeFileSync('/tmp/mv-anime-sources-report.json', JSON.stringify(report, null, 2));
    console.log('\n=== COMBINED COVERAGE ===');
    console.log(`${totalPlayable}/${imported.length} (${report.combinedCoveragePct}%) have playable servers from >= 1 source`);
    console.log('\n=== PER-PROVIDER SUMMARY ===');
    for (const [id, st] of Object.entries(summaryStats)) {
      console.log(`  ${id.padEnd(10)} eps: ${st.epRate.padEnd(6)} srv: ${st.srvRate.padEnd(6)} avg: ${st.avgLatencyMs}ms`);
    }
    console.log('\nReport written to /tmp/mv-anime-sources-report.json');
  } finally {
    proc.kill('SIGTERM');
    await new Promise(r => setTimeout(r, 300));
  }
}

main().catch(err => {
  console.error(err);
  process.exit(1);
});

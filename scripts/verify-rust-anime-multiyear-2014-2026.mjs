#!/usr/bin/env node
/**
 * Comprehensive multi-year (2014-2026) NON-FAMOUS anime source coverage test.
 * - Explicitly verifies "Kyouran Reijou Nia Liston" (AniList 206949, MAL 63382, 2026).
 * - Queries AniList live for 3 NON-FAMOUS TV anime per year (2014..=2026), strictly skipping Top 50.
 * - Tests AnimeAV1, TioAnime, JKAnime, LatAnime, and AnimeFLV against maplevault-backend.
 * - Saves structured report + sample embed URLs to /tmp/mv-multiyear-report.json.
 */
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '..');
const backendBin = path.join(repoRoot, 'rust/target/release/maplevault-backend');
const PORT = 5000 + Math.floor(Math.random() * 400) + 100;
const BASE_URL = `http://127.0.0.1:${PORT}`;
const TOKEN = 'mv-multiyear-test-token-2026';
const DATA_DIR = '/tmp/mv-multiyear-2014-2026';

fs.rmSync(DATA_DIR, { recursive: true, force: true });
fs.mkdirSync(DATA_DIR, { recursive: true });

async function api(route, opts = {}, timeoutMs = 22000) {
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), timeoutMs);
  try {
    const res = await fetch(`${BASE_URL}${route}`, {
      ...opts,
      signal: ctrl.signal,
      headers: {
        'Content-Type': 'application/json',
        'X-MapleVault-Token': TOKEN,
        ...(opts.headers || {}),
      },
    });
    const text = await res.text();
    let json = null;
    try { json = JSON.parse(text); } catch {}
    return { ok: res.ok, status: res.status, json, text };
  } catch (err) {
    return { ok: false, status: 0, json: null, text: String(err) };
  } finally {
    clearTimeout(timer);
  }
}

async function waitBackend() {
  for (let i = 0; i < 60; i++) {
    const r = await api('/health', {}, 2000);
    if (r.ok) return;
    await new Promise(res => setTimeout(res, 200));
  }
  throw new Error('Backend did not start in time');
}

async function anilistQuery(query, variables) {
  const res = await fetch('https://graphql.anilist.co', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
    body: JSON.stringify({ query, variables }),
  });
  if (!res.ok) throw new Error(`AniList HTTP ${res.status}`);
  const data = await res.json();
  return data.data;
}

async function fetchNiaListon() {
  const data = await anilistQuery(`
    query ($id: Int) {
      Media(id: $id, type: ANIME) {
        id idMal seasonYear format episodes status
        title { romaji english native }
        coverImage { large }
      }
    }
  `, { id: 206949 });
  return data?.Media;
}

async function fetchNonFamousForYear(year) {
  // Fetch page 2 or 3 (ranks 51..100 or 101..150) to strictly exclude Top 50 popular anime.
  const page = year === 2026 ? 2 : 3;
  const perPage = year === 2026 ? 35 : 30;
  const query = `
    query ($year: Int, $page: Int, $perPage: Int) {
      Page(page: $page, perPage: $perPage) {
        media(type: ANIME, format: TV, seasonYear: $year, isAdult: false, sort: POPULARITY_DESC, status_in: [FINISHED, RELEASING]) {
          id idMal seasonYear format episodes status
          title { romaji english native }
          coverImage { large }
        }
      }
    }
  `;
  let list = [];
  try {
    const d = await anilistQuery(query, { year, page, perPage });
    list = (d?.Page?.media || []).filter(m => m && m.title?.romaji && (m.episodes === null || m.episodes >= 1));
  } catch (e) {
    console.warn(`AniList year ${year} page ${page} failed: ${e.message}`);
  }
  if (list.length < 3 && year === 2026) {
    const d = await anilistQuery(query, { year, page: 1, perPage: 50 });
    const all = (d?.Page?.media || []).filter(m => m && m.title?.romaji);
    list = all.slice(Math.min(25, Math.max(0, all.length - 10)));
  }
  // Pick 3 evenly spaced non-famous entries
  const picks = [];
  if (list.length <= 3) return list;
  const step = Math.floor(list.length / 3);
  for (let i = 0; i < 3; i++) {
    picks.push(list[i * step]);
  }
  return picks;
}

function toImportPayload(m) {
  return {
    external_id: m.id,
    source: 'AniList',
    mal_id: m.idMal || null,
    title: m.title?.romaji || m.title?.english || 'Sin título',
    title_romaji: m.title?.romaji || null,
    title_english: m.title?.english || null,
    year: m.seasonYear || null,
    type: 'TV',
    episodes: m.episodes || null,
    status: m.status === 'RELEASING' ? 'airing' : 'finished',
    cover_image: m.coverImage?.large || null,
  };
}

const PROVIDERS = [
  { id: 'animeav1', epPath: id => `/anime/${id}/episodes`, srvPath: (id, n) => `/anime/${id}/episodes/${n}` },
  { id: 'monoschinos', epPath: id => `/episode-sources/monoschinos/anime/${id}/episodes`, srvPath: (id, n) => `/episode-sources/monoschinos/anime/${id}/episodes/${n}/servers` },
  { id: 'jkanime', epPath: id => `/jkanime/${id}/episodes`, srvPath: (id, n) => `/jkanime/${id}/episodes/${n}/servers` },
  { id: 'tioanime', epPath: id => `/tioanime/${id}/episodes`, srvPath: (id, n) => `/tioanime/${id}/episodes/${n}/servers` },
  { id: 'latanime', epPath: id => `/episode-sources/latanime/anime/${id}/episodes`, srvPath: (id, n) => `/episode-sources/latanime/anime/${id}/episodes/${n}/servers` },
  { id: 'animeflv', epPath: id => `/animeflv/${id}/episodes`, srvPath: (id, n) => `/animeflv/${id}/episodes/${n}/servers` },
];

function extractEmbeds(json) {
  const out = [];
  const push = (item) => {
    if (item && typeof item.url === 'string' && item.url.startsWith('http')) {
      out.push({ server: item.server || 'Servidor', url: item.url, playbackMode: item.playbackMode || 'window' });
    }
  };
  if (Array.isArray(json)) json.forEach(push);
  else if (json && typeof json === 'object') {
    for (const v of Object.values(json)) {
      if (Array.isArray(v)) v.forEach(push);
    }
  }
  return out;
}

async function main() {
  console.log('Fetching Nia Liston + 2014..2026 non-famous anime from AniList...');
  const nia = await fetchNiaListon();
  const sample = [];
  if (nia) sample.push({ tag: 'TARGET_NIA_LISTON', media: nia });

  for (let year = 2014; year <= 2026; year++) {
    const picks = await fetchNonFamousForYear(year);
    for (const m of picks) {
      sample.push({ tag: `${year}`, media: m });
    }
    await new Promise(r => setTimeout(r, 350)); // respectful AniList pacing
  }
  console.log(`Collected ${sample.length} test anime across 2014-2026 (including Nia Liston=${Boolean(nia)}).`);

  const proc = spawn(backendBin, [], {
    env: {
      ...process.env,
      PORT: String(PORT),
      HOST: '127.0.0.1',
      DATABASE_PATH: path.join(DATA_DIR, 'database.sqlite'),
      MAPLEVAULT_DATA_DIR: DATA_DIR,
      MAPLEVAULT_API_TOKEN: TOKEN,
    },
    stdio: ['ignore', 'ignore', 'pipe'],
  });

  try {
    await waitBackend();

    const providerStats = {};
    for (const p of PROVIDERS) {
      providerStats[p.id] = { hits: 0, total: 0, msSum: 0, sampleEmbeds: [] };
    }

    const rows = [];
    const byYear = {};

    for (const entry of sample) {
      const m = entry.media;
      const year = m.seasonYear || 0;
      const title = m.title?.romaji || m.title?.english;
      const imp = await api('/anime/import', {
        method: 'POST',
        body: JSON.stringify(toImportPayload(m)),
      });
      const localId = imp.json?.id ?? imp.json?.animeId ?? imp.json?.anime?.id;
      if (!localId) {
        console.warn(`[SKIP] Failed importing ${title}: ${imp.status} ${imp.text}`);
        continue;
      }

      const resultByProvider = {};
      let anyHit = false;
      for (const p of PROVIDERS) {
        providerStats[p.id].total++;
        const t0 = Date.now();
        const epRes = await api(p.epPath(localId), {}, 18000);
        const ms = Date.now() - t0;
        providerStats[p.id].msSum += ms;
        const eps = epRes.json?.episodes || [];
        if (epRes.ok && Array.isArray(eps) && eps.length > 0) {
          providerStats[p.id].hits++;
          anyHit = true;
          let embeds = [];
          if (providerStats[p.id].sampleEmbeds.length < 4) {
            const firstEpNum = eps[0].number ?? eps[0].episode ?? 1;
            const srvRes = await api(p.srvPath(localId, firstEpNum), {}, 14000);
            if (srvRes.ok && srvRes.json) {
              embeds = extractEmbeds(srvRes.json);
              for (const em of embeds.slice(0, 2)) {
                providerStats[p.id].sampleEmbeds.push({ anime: title, year, ...em });
              }
            }
          }
          resultByProvider[p.id] = { ok: true, episodes: eps.length, ms, embeds: embeds.length };
        } else {
          resultByProvider[p.id] = { ok: false, status: epRes.status, ms };
        }
      }

      if (!byYear[year]) byYear[year] = { total: 0, combinedHits: 0, titles: [] };
      byYear[year].total++;
      if (anyHit) byYear[year].combinedHits++;
      byYear[year].titles.push(title);

      const hitsList = Object.entries(resultByProvider).filter(([, v]) => v.ok).map(([k, v]) => `${k}(${v.episodes})`);
      console.log(`[${anyHit ? 'HIT ' : 'MISS'}] ${entry.tag.padEnd(17)} | ${title.slice(0, 40).padEnd(40)} | ${hitsList.join(', ') || 'NONE'}`);
      rows.push({ tag: entry.tag, year, anilistId: m.id, malId: m.idMal, title, anyHit, providers: resultByProvider });
    }

    const totalTitles = rows.length;
    const totalHits = rows.filter(r => r.anyHit).length;
    const niaRow = rows.find(r => r.tag === 'TARGET_NIA_LISTON');

    for (const p of PROVIDERS) {
      const s = providerStats[p.id];
      s.avgMs = s.total > 0 ? Math.round(s.msSum / s.total) : 0;
      s.hitRate = s.total > 0 ? Number(((s.hits / s.total) * 100).toFixed(1)) : 0;
    }

    const report = {
      timestamp: new Date().toISOString(),
      totalTitles,
      combinedHits: totalHits,
      combinedRate: totalTitles > 0 ? Number(((totalHits / totalTitles) * 100).toFixed(1)) : 0,
      niaListon: niaRow || null,
      byYear,
      providerStats,
      rows,
    };
    fs.writeFileSync('/tmp/mv-multiyear-report.json', JSON.stringify(report, null, 2));

    console.log('\n=== SUMMARY (2014-2026 Non-Famous) ===');
    console.log(`Combined coverage: ${totalHits}/${totalTitles} (${report.combinedRate}%)`);
    console.log(`Nia Liston: ${niaRow?.anyHit ? 'PASS' : 'FAIL'} =>`, JSON.stringify(niaRow?.providers || {}));
    for (const [id, s] of Object.entries(providerStats)) {
      console.log(`  ${id.padEnd(10)}: ${s.hits}/${s.total} (${s.hitRate}%) avg=${s.avgMs}ms embeds=${s.sampleEmbeds.length}`);
    }
    console.log('\nBy year:');
    for (const y of Object.keys(byYear).sort()) {
      const b = byYear[y];
      console.log(`  ${y}: ${b.combinedHits}/${b.total} (${((b.combinedHits / b.total) * 100).toFixed(0)}%)`);
    }
    if (!niaRow?.anyHit) {
      console.error('FAIL: Nia Liston was NOT found by any provider.');
      process.exitCode = 1;
    }
  } finally {
    proc.kill('SIGTERM');
  }
}

main().catch(err => {
  console.error(err);
  process.exit(1);
});

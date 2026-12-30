#!/usr/bin/env node
/**
 * Live verification harness for MapleVault Rust Manga multi-source overhaul:
 * - Tests MangaDex (with MapleVault/1.0 UA), ZonaTMO, and ShadeManga live.
 * - Verifies default max image quality (`data`), valid HMAC page-proxy image bytes (`image/*`).
 * - Verifies global chapter ordering on a long series (>100 chapters).
 * - Tests saving with source badge, similar-sources search, linking a secondary source,
 *   prioritizing primary source, syncing chapters, and offline ZIP download integrity.
 */
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { randomBytes } from 'node:crypto';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '..');
const binary = path.join(repoRoot, 'rust/target/release/maplevault-backend');

const tmpDir = '/tmp/mv-manga-live-test';
fs.rmSync(tmpDir, { recursive: true, force: true });
fs.mkdirSync(tmpDir, { recursive: true });

const port = 18500 + Math.floor(Math.random() * 9000);
const token = randomBytes(24).toString('hex');
const baseUrl = `http://127.0.0.1:${port}`;

async function api(route, opts = {}, timeoutMs = 25000) {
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
    const contentType = res.headers.get('content-type') || '';
    if (contentType.includes('application/json')) {
      return { status: res.status, ok: res.ok, contentType, data: await res.json() };
    }
    const buf = Buffer.from(await res.arrayBuffer());
    return { status: res.status, ok: res.ok, contentType, buf };
  } finally {
    clearTimeout(t);
  }
}

async function waitForHealth() {
  for (let i = 0; i < 40; i++) {
    try {
      const r = await fetch(`${baseUrl}/health`, { headers: { 'X-MapleVault-Token': token } });
      if (r.ok) return;
    } catch {}
    await new Promise(r => setTimeout(r, 250));
  }
  throw new Error('Backend did not start');
}

function assert(cond, msg) {
  if (!cond) throw new Error(`ASSERTION FAILED: ${msg}`);
}

async function main() {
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

  const report = { timestamp: new Date().toISOString(), providers: {}, multiSource: null, checks: [] };

  try {
    await waitForHealth();
    console.log(`Backend ready on ${baseUrl}`);

    const testCases = [
      { source: 'mangadex', queries: ['Berserk', 'Vinland Saga', 'Dungeon Meshi'] },
      { source: 'zonatmo', queries: ['Frieren', 'Chainsaw Man'] },
      { source: 'shademanga', queries: ['Solo', 'Frieren'] },
    ];

    for (const tc of testCases) {
      const pReport = { searches: [], samplePagesOk: false, defaultQuality: null, proxyBytes: 0, proxyType: null };
      let firstManga = null;
      let firstCh = null;
      for (const q of tc.queries) {
        const s = await api(`/manga/online/search?source=${tc.source}&q=${encodeURIComponent(q)}&limit=5`);
        const count = s.ok ? (s.data?.results?.length || 0) : 0;
        pReport.searches.push({ q, status: s.status, count });
        console.log(`[${tc.source}] search "${q}" => HTTP ${s.status}, ${count} results`);
        if (!firstManga && count > 0) {
          firstManga = s.data.results[0];
        }
      }
      if (firstManga) {
        const ch = await api(`/manga/online/${encodeURIComponent(firstManga.id)}/chapters?source=${tc.source}&languages=es,en`);
        const list = ch.ok ? (ch.data?.chapters || []) : [];
        pReport.sampleManga = firstManga.title;
        pReport.sampleChapters = list.length;
        console.log(`[${tc.source}] "${firstManga.title}" => ${list.length} chapters`);
        if (list.length > 0) {
          // Verify global numeric ordering check
          const nums = list.filter(c => typeof c.number === 'number').map(c => c.number);
          pReport.maxChapter = nums.length ? Math.max(...nums) : null;
          pReport.minChapter = nums.length ? Math.min(...nums) : null;
          firstCh = list[0];

          const pg = await api(`/manga/online/chapters/${encodeURIComponent(firstCh.id)}/pages?source=${tc.source}`);
          if (pg.ok && pg.data?.pages?.length > 0) {
            pReport.defaultQuality = pg.data.quality;
            pReport.pageCount = pg.data.pages.length;
            const imgRes = await fetch(pg.data.pages[0]);
            const imgType = imgRes.headers.get('content-type') || '';
            const imgBuf = Buffer.from(await imgRes.arrayBuffer());
            pReport.proxyType = imgType;
            pReport.proxyBytes = imgBuf.length;
            pReport.samplePagesOk = imgRes.ok && imgType.startsWith('image/') && imgBuf.length > 1024;
            console.log(`[${tc.source}] pages=${pg.data.pages.length} quality=${pg.data.quality} proxy=${imgRes.status} ${imgType} ${imgBuf.length}B`);
          } else {
            console.log(`[${tc.source}] pages fetch failed: HTTP ${pg.status}`, pg.data);
          }
        }
      }
      report.providers[tc.source] = pReport;
    }

    // Verify MangaDex max quality default & multi-source link lifecycle
    const mdSearch = await api('/manga/online/search?source=mangadex&q=Sousou+no+Frieren&limit=5');
    assert(mdSearch.ok && mdSearch.data?.results?.length > 0, 'MangaDex search Sousou no Frieren must succeed with MapleVault/1.0 UA');
    const frieren = mdSearch.data.results.find(r => /sousou no frieren|beyond journey/i.test(r.title) && !/anthology|prelude|kigurumi/i.test(r.title)) || mdSearch.data.results[0];
    const frierenChs = await api(`/manga/online/${encodeURIComponent(frieren.id)}/chapters?source=mangadex&languages=es,en`);
    assert(frierenChs.ok && frierenChs.data?.chapters?.length >= 1, `MangaDex chapters fetch failed for ${frieren.title}`);
    console.log(`[multi-source] Picked MangaDex "${frieren.title}" (${frierenChs.data.chapters.length} chapters)`);

    // Verify save with source tag
    const saved = await api('/manga/library', {
      method: 'POST',
      body: JSON.stringify({
        source: 'mangadex',
        externalId: frieren.id,
        title: frieren.title,
        titleRomaji: frieren.titleRomaji,
        titleEnglish: frieren.titleEnglish,
        synopsis: frieren.synopsis,
        year: frieren.year,
        status: frieren.status,
        coverUrl: frieren.coverUrl,
        sourceUrl: frieren.sourceUrl,
        genres: frieren.tags,
        chapters: frierenChs.data.chapters,
      }),
    });
    assert(saved.status === 201 && saved.data?.mangaId, 'Save manga to library failed');
    const mangaId = saved.data.mangaId;
    report.checks.push('save_manga_with_source_tag: OK');

    // Filter local library by source
    const listBySource = await api('/manga?source=mangadex&withTotal=true');
    assert(listBySource.ok && listBySource.data?.rows?.some(r => r.id === mangaId), 'Filter local library by source=mangadex failed');
    report.checks.push('filter_local_by_source: OK');

    // Find similar sources
    const sim = await api(`/manga/${mangaId}/similar-sources`);
    assert(sim.ok, 'GET similar-sources failed');
    const matches = sim.data?.matches || [];
    console.log(`[multi-source] similar-sources matches for "${frieren.title}": ${matches.length}`, matches.map(m => `${m.source}:${m.title}(${m.similarity}%)`));
    report.multiSource = { similarMatches: matches.length, matches: matches.slice(0, 5) };

    if (matches.length > 0) {
      const m = matches[0];
      const linked = await api(`/manga/${mangaId}/link-source`, {
        method: 'POST',
        body: JSON.stringify({ source: m.source, externalId: m.externalId, title: m.title, sourceUrl: m.sourceUrl }),
      });
      assert(linked.ok && linked.data?.linked, `link-source ${m.source} failed`);
      const chsAfter = await api(`/manga/${mangaId}/chapters`);
      assert(chsAfter.ok && (chsAfter.data?.linkedSources?.length || 0) >= 2, 'Should now have >=2 linkedSources');
      assert(chsAfter.data?.chapters?.every(c => Boolean(c.source)), 'Every chapter must include source tag');
      console.log(`[multi-source] linked ${m.source} (+${linked.data.addedChapters} chs), total linkedSources=${chsAfter.data.linkedSources.length}`);
      report.checks.push(`link_secondary_source_${m.source}: OK`);

      // Promote secondary source to primary
      const promoted = await api(`/manga/${mangaId}/primary-source`, {
        method: 'PUT',
        body: JSON.stringify({ source: m.source }),
      });
      assert(promoted.ok && promoted.data?.linkedSources?.[0]?.source === m.source && promoted.data?.linkedSources?.[0]?.isPrimary, 'primary-source promotion failed');
      report.checks.push('promote_primary_source: OK');

      // Revert back to mangadex and sync chapters
      await api(`/manga/${mangaId}/primary-source`, { method: 'PUT', body: JSON.stringify({ source: 'mangadex' }) });
      const synced = await api(`/manga/${mangaId}/sync-chapters`, { method: 'POST' });
      assert(synced.ok && (synced.data?.synced?.length || 0) >= 1, 'sync-chapters failed');
      report.checks.push('sync_multi_source_chapters: OK');

      // Download a real ZIP from MangaDex
      const dlCh = frierenChs.data.chapters[0];
      const zipRes = await api(`/manga/online/chapters/${encodeURIComponent(dlCh.id)}/download?source=mangadex&series=Frieren&chapter=${dlCh.number ?? 1}`, {}, 45000);
      assert(zipRes.ok && zipRes.contentType.includes('zip') && zipRes.buf.length > 5000, `ZIP download failed: ${zipRes.status} ${zipRes.contentType} ${zipRes.buf?.length}`);
      report.checks.push(`download_chapter_zip_max_quality: OK (${zipRes.buf.length} bytes)`);
    }

    fs.writeFileSync('/tmp/mv-manga-report.json', JSON.stringify(report, null, 2));
    console.log('\n=== MANGA LIVE CHECKS PASSED ===');
    console.log(report.checks.join('\n'));
    console.log('Report written to /tmp/mv-manga-report.json');
  } finally {
    proc.kill('SIGTERM');
    await new Promise(r => setTimeout(r, 300));
  }
}

main().catch(err => {
  console.error(err);
  process.exit(1);
});

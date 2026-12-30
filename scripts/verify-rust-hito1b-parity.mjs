import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';

const RUST_BIN = path.resolve('rust/target/release/maplevault-backend');
const NODE_ENTRY = path.resolve('app/backend/dist/server.js');
const API_TOKEN = crypto.randomBytes(24).toString('hex');
const INSTANCE_ID = 'hito1b-parity-001';

function getFreePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.on('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const addr = srv.address();
      srv.close((err) => (err ? reject(err) : resolve(addr.port)));
    });
  });
}

async function waitForHealth(baseUrl, timeoutMs = 15000) {
  const start = performance.now();
  while (performance.now() - start < timeoutMs) {
    try {
      const res = await fetch(`${baseUrl}/health`);
      if (res.ok) return;
    } catch {
      // retry
    }
    await new Promise((r) => setTimeout(r, 15));
  }
  throw new Error(`Server ${baseUrl} did not become healthy`);
}

function spawnServer(cmd, args, port, dbPath) {
  const child = spawn(cmd, args, {
    env: {
      ...process.env,
      PORT: String(port),
      MAPLEVAULT_HOST: '127.0.0.1',
      MAPLEVAULT_INSTANCE_ID: INSTANCE_ID,
      MAPLEVAULT_API_TOKEN: API_TOKEN,
      DATABASE_PATH: dbPath,
      NODE_ENV: 'test',
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let logs = '';
  child.stdout.on('data', (c) => (logs += c.toString()));
  child.stderr.on('data', (c) => (logs += c.toString()));
  return { child, baseUrl: `http://127.0.0.1:${port}`, getLogs: () => logs };
}

async function stopServer(srv) {
  if (!srv?.child || srv.child.exitCode !== null) return;
  srv.child.kill('SIGTERM');
  await new Promise((resolve) => {
    const timer = setTimeout(() => {
      try { srv.child.kill('SIGKILL'); } catch {}
      resolve();
    }, 3000);
    srv.child.once('exit', () => { clearTimeout(timer); resolve(); });
  });
}

async function apiFetch(baseUrl, pathname, opts = {}) {
  const headers = {
    'X-MapleVault-Token': API_TOKEN,
    ...(opts.headers || {}),
  };
  if (opts.body !== undefined) headers['Content-Type'] = 'application/json';
  const res = await fetch(`${baseUrl}${pathname}`, {
    method: opts.method || 'GET',
    headers,
    body: opts.body !== undefined ? JSON.stringify(opts.body) : undefined,
  });
  const text = await res.text();
  let json = null;
  try { json = text ? JSON.parse(text) : null; } catch {}
  return { status: res.status, headers: res.headers, json, text };
}

async function main() {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'maplevault-hito1b-'));
  let rustSrv = null;
  let nodeSrv = null;
  const checks = [];
  const check = async (name, fn) => {
    await fn();
    checks.push(name);
  };

  try {
    const [rustPort, nodePort] = await Promise.all([getFreePort(), getFreePort()]);
    const rustDb = path.join(tmpDir, 'rust', 'database.sqlite');
    const nodeDb = path.join(tmpDir, 'node', 'database.sqlite');

    rustSrv = spawnServer(RUST_BIN, [], rustPort, rustDb);
    nodeSrv = spawnServer(process.execPath, [NODE_ENTRY], nodePort, nodeDb);
    await Promise.all([waitForHealth(rustSrv.baseUrl), waitForHealth(nodeSrv.baseUrl)]);
    const rUrl = rustSrv.baseUrl;
    const nUrl = nodeSrv.baseUrl;

    let rAnimeId = null;
    let nAnimeId = null;

    await check('Seed anime + translation decoration on GET /anime and GET /anime/:id', async () => {
      const payload = {
        external_id: 154587,
        source: 'AniList',
        title: 'Frieren',
        synopsis: 'After a ten-year quest to defeat the Demon King, Frieren begins a new journey.',
        year: 2023,
        season: 'fall',
        status: 'finished',
        type: 'tv',
        episodes: 28,
        score: 9.3,
        popularity: 50000,
        genres: ['Adventure', 'Fantasy', 'Sci-Fi'],
      };
      const [rImp, nImp] = await Promise.all([
        apiFetch(rUrl, '/anime/import', { method: 'POST', body: payload }),
        apiFetch(nUrl, '/anime/import', { method: 'POST', body: payload }),
      ]);
      assert.equal(rImp.status, 200);
      assert.equal(nImp.status, 200);
      rAnimeId = rImp.json.id;
      nAnimeId = nImp.json.id;

      const [rList, nList] = await Promise.all([
        apiFetch(rUrl, '/anime?withTotal=true'),
        apiFetch(nUrl, '/anime?withTotal=true'),
      ]);
      assert.equal(rList.status, 200);
      assert.equal(nList.status, 200);
      assert.equal(rList.json.total, nList.json.total);
      const rItem = rList.json.items[0];
      const nItem = nList.json.items[0];
      assert.ok(Array.isArray(rItem.genres_es) && rItem.genres_es.length === 3);
      assert.equal(rItem.status_label_es, nItem.status_label_es);
      assert.equal(rItem.type_label_es, nItem.type_label_es);
      assert.equal(typeof rItem.translation, 'object');
      assert.equal(rItem.translation.synopsisStatus, 'deferred');

      const [rDetail, nDetail] = await Promise.all([
        apiFetch(rUrl, `/anime/${rAnimeId}`),
        apiFetch(nUrl, `/anime/${nAnimeId}`),
      ]);
      assert.equal(rDetail.status, 200);
      assert.equal(nDetail.status, 200);
      assert.equal(rDetail.json.status_label_es, nDetail.json.status_label_es);
      assert.equal(rDetail.json.type_label_es, nDetail.json.type_label_es);
      assert.equal(rDetail.json.synopsis_original, payload.synopsis);
      assert.ok(rDetail.json.translation && typeof rDetail.json.translation.synopsisStatus === 'string');
    });

    await check('GET /search (empty) and GET /anime/external/anilist/bad (400)', async () => {
      const [rSearch, nSearch] = await Promise.all([
        apiFetch(rUrl, '/search?q='),
        apiFetch(nUrl, '/search?q='),
      ]);
      assert.equal(rSearch.status, 200);
      assert.equal(nSearch.status, 200);
      assert.deepEqual(rSearch.json, []);
      assert.deepEqual(nSearch.json, []);

      const [rExt, nExt] = await Promise.all([
        apiFetch(rUrl, '/anime/external/anilist/bad'),
        apiFetch(nUrl, '/anime/external/anilist/bad'),
      ]);
      assert.equal(rExt.status, 400);
      assert.equal(nExt.status, 400);
    });

    await check('Scraping status, sources, logs, and validation parity', async () => {
      const [rStatus, nStatus] = await Promise.all([
        apiFetch(rUrl, '/scraping/status'),
        apiFetch(nUrl, '/scraping/status'),
      ]);
      assert.equal(rStatus.status, 200);
      assert.equal(nStatus.status, 200);
      assert.equal(rStatus.json.state, 'idle');
      assert.equal(nStatus.json.state, 'idle');
      for (const k of ['jobId', 'jobType', 'state', 'completedSeasons', 'totalSeasons', 'progressPercent', 'message']) {
        assert.ok(k in rStatus.json, `missing key ${k} in Rust /scraping/status`);
      }

      const [rSrc, nSrc] = await Promise.all([
        apiFetch(rUrl, '/scraping/sources'),
        apiFetch(nUrl, '/scraping/sources'),
      ]);
      assert.equal(rSrc.status, 200);
      assert.equal(nSrc.status, 200);
      assert.equal(rSrc.json.length, nSrc.json.length);
      assert.ok(rSrc.json.length >= 4);

      const targetId = rSrc.json[0].id;
      const nTargetId = nSrc.json.find((s) => s.name === rSrc.json[0].name).id;
      const [rPutOk, nPutOk] = await Promise.all([
        apiFetch(rUrl, `/scraping/sources/${targetId}`, { method: 'PUT', body: { enabled: false, rate_limit: 1500 } }),
        apiFetch(nUrl, `/scraping/sources/${nTargetId}`, { method: 'PUT', body: { enabled: false, rate_limit: 1500 } }),
      ]);
      assert.equal(rPutOk.status, 200);
      assert.equal(nPutOk.status, 200);

      const [rPutBad, nPutBad] = await Promise.all([
        apiFetch(rUrl, `/scraping/sources/${targetId}`, { method: 'PUT', body: { enabled: true, rate_limit: 100 } }),
        apiFetch(nUrl, `/scraping/sources/${nTargetId}`, { method: 'PUT', body: { enabled: true, rate_limit: 100 } }),
      ]);
      assert.equal(rPutBad.status, 400);
      assert.equal(nPutBad.status, 400);

      const [rLogs, nLogs] = await Promise.all([
        apiFetch(rUrl, '/scraping/logs'),
        apiFetch(nUrl, '/scraping/logs'),
      ]);
      assert.equal(rLogs.status, 200);
      assert.equal(nLogs.status, 200);
      assert.ok(Array.isArray(rLogs.json));

      const [rBadSeason, nBadSeason] = await Promise.all([
        apiFetch(rUrl, '/scraping/sync-season', { method: 'POST', body: { year: 1800, season: 'monsoon' } }),
        apiFetch(nUrl, '/scraping/sync-season', { method: 'POST', body: { year: 1800, season: 'monsoon' } }),
      ]);
      assert.equal(rBadSeason.status, 400);
      assert.equal(nBadSeason.status, 400);

      const [rBadYears, nBadYears] = await Promise.all([
        apiFetch(rUrl, '/scraping/sync-years', { method: 'POST', body: { startYear: 1800 } }),
        apiFetch(nUrl, '/scraping/sync-years', { method: 'POST', body: { startYear: 1800 } }),
      ]);
      assert.equal(rBadYears.status, 400);
      assert.equal(nBadYears.status, 400);
    });

    await check('Watched episodes toggle syncs user_list.episodes_watched', async () => {
      await Promise.all([
        apiFetch(rUrl, '/user-list', { method: 'POST', body: { anime_id: rAnimeId, watch_status: 'watching', episodes_watched: 0 } }),
        apiFetch(nUrl, '/user-list', { method: 'POST', body: { anime_id: nAnimeId, watch_status: 'watching', episodes_watched: 0 } }),
      ]);
      const [rWatchOn, nWatchOn] = await Promise.all([
        apiFetch(rUrl, `/anime/${rAnimeId}/episodes/1/watch`, { method: 'POST', body: { watched: true } }),
        apiFetch(nUrl, `/anime/${nAnimeId}/episodes/1/watch`, { method: 'POST', body: { watched: true } }),
      ]);
      assert.equal(rWatchOn.status, 200);
      assert.equal(nWatchOn.status, 200);
      assert.equal(rWatchOn.json.watchedCount, 1);
      assert.equal(nWatchOn.json.watchedCount, 1);

      const [rList1, nList1] = await Promise.all([
        apiFetch(rUrl, `/anime/${rAnimeId}/watched-episodes`),
        apiFetch(nUrl, `/anime/${nAnimeId}/watched-episodes`),
      ]);
      assert.deepEqual(rList1.json, [1]);
      assert.deepEqual(nList1.json, [1]);

      const [rUserList, nUserList] = await Promise.all([
        apiFetch(rUrl, '/user-list'),
        apiFetch(nUrl, '/user-list'),
      ]);
      assert.equal(rUserList.json[0].episodes_watched, 1);
      assert.equal(nUserList.json[0].episodes_watched, 1);

      const [rWatchOff, nWatchOff] = await Promise.all([
        apiFetch(rUrl, `/anime/${rAnimeId}/episodes/1/watch`, { method: 'POST', body: { watched: false } }),
        apiFetch(nUrl, `/anime/${nAnimeId}/episodes/1/watch`, { method: 'POST', body: { watched: false } }),
      ]);
      assert.equal(rWatchOff.json.watchedCount, 0);
      assert.equal(nWatchOff.json.watchedCount, 0);
    });

    await check('External episode sources providers and validation parity', async () => {
      const [rProv, nProv] = await Promise.all([
        apiFetch(rUrl, '/episode-sources'),
        apiFetch(nUrl, '/episode-sources'),
      ]);
      assert.equal(rProv.status, 200);
      assert.equal(nProv.status, 200);
      const rIds = rProv.json.map((p) => p.id);
      const nIds = nProv.json.map((p) => p.id);
      assert.deepEqual(rIds, ['gogoanime', 'animepahe', 'aniwaves', 'aniwatch']);
      assert.deepEqual(rIds, nIds);

      const [r404, n404] = await Promise.all([
        apiFetch(rUrl, `/episode-sources/unknown/anime/${rAnimeId}/episodes`),
        apiFetch(nUrl, `/episode-sources/unknown/anime/${nAnimeId}/episodes`),
      ]);
      assert.equal(r404.status, 404);
      assert.equal(n404.status, 404);

      const [r400, n400] = await Promise.all([
        apiFetch(rUrl, '/episode-sources/gogoanime/anime/bad/episodes'),
        apiFetch(nUrl, '/episode-sources/gogoanime/anime/bad/episodes'),
      ]);
      assert.equal(r400.status, 400);
      assert.equal(n400.status, 400);
    });

    await check('Manga online providers and input validation parity', async () => {
      const [rProv, nProv] = await Promise.all([
        apiFetch(rUrl, '/manga/online/providers'),
        apiFetch(nUrl, '/manga/online/providers'),
      ]);
      assert.equal(rProv.status, 200);
      assert.equal(nProv.status, 200);
      assert.equal(rProv.json.defaultProvider, 'mangadex');
      assert.equal(nProv.json.defaultProvider, 'mangadex');
      assert.deepEqual(
        rProv.json.providers.map((p) => p.id),
        nProv.json.providers.map((p) => p.id)
      );

      const [rShort, nShort] = await Promise.all([
        apiFetch(rUrl, '/manga/online/search?q=a'),
        apiFetch(nUrl, '/manga/online/search?q=a'),
      ]);
      assert.equal(rShort.status, 400);
      assert.equal(nShort.status, 400);

      const [rBadProv, nBadProv] = await Promise.all([
        apiFetch(rUrl, '/manga/online/search?source=nope&q=frieren'),
        apiFetch(nUrl, '/manga/online/search?source=nope&q=frieren'),
      ]);
      assert.equal(rBadProv.status, 400);
      assert.equal(nBadProv.status, 400);

      const [rBadMangaId, nBadMangaId] = await Promise.all([
        apiFetch(rUrl, '/manga/online/not-a-uuid/chapters'),
        apiFetch(nUrl, '/manga/online/not-a-uuid/chapters'),
      ]);
      assert.equal(rBadMangaId.status, 400);
      assert.equal(nBadMangaId.status, 400);

      const [rBadChapId, nBadChapId] = await Promise.all([
        apiFetch(rUrl, '/manga/online/chapters/not-a-uuid/pages'),
        apiFetch(nUrl, '/manga/online/chapters/not-a-uuid/pages'),
      ]);
      assert.equal(rBadChapId.status, 400);
      assert.equal(nBadChapId.status, 400);
    });

    await check('Manga library CRUD, withTotal rows contract, user-list, chapters, and sources', async () => {
      const mangaPayload = {
        source: 'mangadex',
        externalId: 'b0b721ff-c388-4486-aa0f-c2b0bb321512',
        title: 'Sousou no Frieren',
        synopsis: 'An elf mage sets off on a journey to understand humanity.',
        status: 'publishing',
        year: 2020,
        contentRating: 'safe',
        coverUrl: 'https://uploads.mangadex.org/covers/example.jpg',
        sourceUrl: 'https://mangadex.org/title/b0b721ff-c388-4486-aa0f-c2b0bb321512',
        genres: ['Adventure', 'Fantasy'],
      };
      const [rSave, nSave] = await Promise.all([
        apiFetch(rUrl, '/manga/library', { method: 'POST', body: mangaPayload }),
        apiFetch(nUrl, '/manga/library', { method: 'POST', body: mangaPayload }),
      ]);
      assert.equal(rSave.status, 201);
      assert.equal(nSave.status, 201);
      const rMangaId = rSave.json.mangaId;
      const nMangaId = nSave.json.mangaId;

      const [rList, nList] = await Promise.all([
        apiFetch(rUrl, '/manga?withTotal=true'),
        apiFetch(nUrl, '/manga?withTotal=true'),
      ]);
      assert.equal(rList.status, 200);
      assert.equal(nList.status, 200);
      assert.ok(Array.isArray(rList.json.rows), 'Rust /manga?withTotal=true must return rows[]');
      assert.equal(rList.json.total, nList.json.total);
      assert.equal(rList.json.total, 1);

      const [rGet, nGet] = await Promise.all([
        apiFetch(rUrl, `/manga/${rMangaId}`),
        apiFetch(nUrl, `/manga/${nMangaId}`),
      ]);
      assert.equal(rGet.status, 200);
      assert.equal(nGet.status, 200);
      assert.equal(rGet.json.synopsis_original, mangaPayload.synopsis);
      assert.ok(rGet.json.translation && typeof rGet.json.translation.status === 'string');
      assert.equal(rGet.json.translation.status, nGet.json.translation.status);

      const [rUlOk, nUlOk] = await Promise.all([
        apiFetch(rUrl, `/manga/${rMangaId}/user-list`, {
          method: 'PUT',
          body: { read_status: 'reading', chapters_read: 5, user_score: 9, favorite: 1, notes: 'Excelente' },
        }),
        apiFetch(nUrl, `/manga/${nMangaId}/user-list`, {
          method: 'PUT',
          body: { read_status: 'reading', chapters_read: 5, user_score: 9, favorite: 1, notes: 'Excelente' },
        }),
      ]);
      assert.equal(rUlOk.status, 200);
      assert.equal(nUlOk.status, 200);

      const [rUlBad, nUlBad] = await Promise.all([
        apiFetch(rUrl, `/manga/${rMangaId}/user-list`, {
          method: 'PUT',
          body: { read_status: 'invalid_status' },
        }),
        apiFetch(nUrl, `/manga/${nMangaId}/user-list`, {
          method: 'PUT',
          body: { read_status: 'invalid_status' },
        }),
      ]);
      assert.equal(rUlBad.status, 400);
      assert.equal(nUlBad.status, 400);

      const [rCh, nCh] = await Promise.all([
        apiFetch(rUrl, `/manga/${rMangaId}/chapters`),
        apiFetch(nUrl, `/manga/${nMangaId}/chapters`),
      ]);
      assert.equal(rCh.status, 200);
      assert.equal(nCh.status, 200);
      assert.deepEqual(rCh.json, nCh.json);

      const [rSources, nSources] = await Promise.all([
        apiFetch(rUrl, '/manga/sources'),
        apiFetch(nUrl, '/manga/sources'),
      ]);
      assert.equal(rSources.status, 200);
      assert.equal(nSources.status, 200);
      assert.deepEqual(
        rSources.json.candidates.map((c) => c.id),
        nSources.json.candidates.map((c) => c.id)
      );
      assert.ok(rSources.json.candidates.every((c) => typeof c.notes === 'string' && c.notes.length > 0));
      assert.equal(rSources.json.providers.length, nSources.json.providers.length);
    });

    console.log(`Hito 1B Parity OK: ${checks.length}/${checks.length} groups passed`);
    for (const c of checks) console.log(`  [PASS] ${c}`);
  } catch (err) {
    console.error('Parity check failed:', err);
    if (rustSrv) console.error('--- RUST LOGS ---\n' + rustSrv.getLogs());
    if (nodeSrv) console.error('--- NODE LOGS ---\n' + nodeSrv.getLogs());
    process.exitCode = 1;
  } finally {
    await Promise.all([stopServer(rustSrv), stopServer(nodeSrv)]);
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

main();

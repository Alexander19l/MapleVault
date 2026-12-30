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
const INSTANCE_ID = 'hito1a-parity-001';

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
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'maplevault-hito1a-'));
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

    await check('POST /anime/import with genres + relations', async () => {
      const payload = {
        external_id: 154587,
        source: 'AniList',
        title: 'Frieren',
        year: 2023,
        season: 'fall',
        status: 'finished',
        type: 'tv',
        episodes: 28,
        score: 9.3,
        popularity: 50000,
        studio: 'Madhouse',
        genres: ['Adventure', 'Drama', 'Fantasy'],
        relations: [{ related_external_id: 999999, relation_type: 'SEQUEL', title: 'Frieren S2', format: 'TV', type: 'ANIME', status: 'NOT_YET_RELEASED', cover_image: '' }],
      };
      const [r, n] = await Promise.all([
        apiFetch(rUrl, '/anime/import', { method: 'POST', body: payload }),
        apiFetch(nUrl, '/anime/import', { method: 'POST', body: payload }),
      ]);
      assert.equal(r.status, 200);
      assert.equal(n.status, 200);
      assert.equal(typeof r.json.id, 'number');
      assert.equal(typeof n.json.id, 'number');
    });

    await check('GET /anime/:id/relations parity', async () => {
      const [rr, nr] = await Promise.all([
        apiFetch(rUrl, '/anime/1/relations'),
        apiFetch(nUrl, '/anime/1/relations'),
      ]);
      assert.equal(rr.status, 200);
      assert.equal(nr.status, 200);
      assert.equal(rr.json.length, 1);
      assert.equal(nr.json.length, 1);
      assert.equal(rr.json[0].title, nr.json[0].title);
      assert.equal(rr.json[0].relation_type, nr.json[0].relation_type);
    });

    await check('GET /recommendations (empty + personalized + cache hit)', async () => {
      const extra1 = { title: 'Match Show', year: 2024, studio: 'Madhouse', score: 8.2, popularity: 1000, genres: ['Fantasy', 'Drama'] };
      const extra2 = { title: 'Other Show', year: 2022, studio: 'Bones', score: 8.0, popularity: 900, genres: ['Sci-Fi'] };
      for (const item of [extra1, extra2]) {
        await apiFetch(rUrl, '/anime', { method: 'POST', body: item });
        await apiFetch(nUrl, '/anime', { method: 'POST', body: item });
      }
      const [rr1, nr1] = await Promise.all([apiFetch(rUrl, '/recommendations'), apiFetch(nUrl, '/recommendations')]);
      assert.equal(rr1.status, 200);
      assert.equal(nr1.status, 200);
      assert.equal(rr1.headers.get('x-maplevault-cache'), 'miss');
      assert.equal(rr1.json[0].title, nr1.json[0].title);

      const rr2 = await apiFetch(rUrl, '/recommendations');
      assert.equal(rr2.headers.get('x-maplevault-cache'), 'hit');

      // Add Frieren to user_list as completed/favorite to trigger personalized ranking
      await Promise.all([
        apiFetch(rUrl, '/user-list', { method: 'POST', body: { anime_id: 1, watch_status: 'completed', favorite: 1, user_score: 10, episodes_watched: 28 } }),
        apiFetch(nUrl, '/user-list', { method: 'POST', body: { anime_id: 1, watch_status: 'completed', favorite: 1, user_score: 10, episodes_watched: 28 } }),
      ]);
      const [rp, np] = await Promise.all([apiFetch(rUrl, '/recommendations'), apiFetch(nUrl, '/recommendations')]);
      assert.equal(rp.json[0].title, 'Match Show');
      assert.equal(np.json[0].title, 'Match Show');
    });

    await check('GET /maintenance/duplicates parity', async () => {
      const dup = { title: 'Dup Show', year: 2021, genres: ['Action'] };
      await Promise.all([
        apiFetch(rUrl, '/anime', { method: 'POST', body: dup }),
        apiFetch(rUrl, '/anime', { method: 'POST', body: dup }),
        apiFetch(nUrl, '/anime', { method: 'POST', body: dup }),
        apiFetch(nUrl, '/anime', { method: 'POST', body: dup }),
      ]);
      const [rd, nd] = await Promise.all([apiFetch(rUrl, '/maintenance/duplicates'), apiFetch(nUrl, '/maintenance/duplicates')]);
      assert.equal(rd.status, 200);
      assert.equal(nd.status, 200);
      assert.equal(rd.json.length, nd.json.length);
      assert.equal(rd.json[0].normalized_title, nd.json[0].normalized_title);
      assert.equal(rd.json[0].count, 2);
    });

    await check('POST /backup/create -> GET /backup/list -> mutate -> POST /backup/restore -> DELETE /backup/:name', async () => {
      const rCreate = await apiFetch(rUrl, '/backup/create', { method: 'POST' });
      const nCreate = await apiFetch(nUrl, '/backup/create', { method: 'POST' });
      assert.equal(rCreate.status, 200);
      assert.equal(nCreate.status, 200);
      assert.ok(rCreate.json.filename.endsWith('.sqlite'));
      assert.ok(nCreate.json.filename.endsWith('.sqlite'));

      const [rList, nList] = await Promise.all([apiFetch(rUrl, '/backup/list'), apiFetch(nUrl, '/backup/list')]);
      // Node runs ensureStartupBackup() on boot (so nList may have +1 initial backup).
      // Verify schema parity and that both created backups are listed.
      assert.ok(rList.json.some((b) => b.name === rCreate.json.filename && b.sizeBytes > 0 && b.createdAt));
      assert.ok(nList.json.some((b) => b.name === nCreate.json.filename && b.sizeBytes > 0 && b.createdAt));
      assert.ok(rList.json.length >= 1);

      const beforeClear = (await apiFetch(rUrl, '/system/health')).json.database.animeCount;
      const clearKeep = await apiFetch(rUrl, '/anime/clear', { method: 'POST', body: { keepUserList: true } });
      assert.equal(clearKeep.status, 200);
      assert.ok(clearKeep.json.deletedCount > 0);
      assert.equal((await apiFetch(rUrl, '/system/health')).json.database.animeCount, 1);

      const restore = await apiFetch(rUrl, '/backup/restore', { method: 'POST', body: { backupPath: rCreate.json.path } });
      assert.equal(restore.status, 200);
      assert.equal((await apiFetch(rUrl, '/system/health')).json.database.animeCount, beforeClear);

      const badDel = await apiFetch(rUrl, '/backup/..%2Fdatabase.sqlite', { method: 'DELETE' });
      assert.equal(badDel.status, 400);

      const delOk = await apiFetch(rUrl, `/backup/${encodeURIComponent(rCreate.json.filename)}`, { method: 'DELETE' });
      assert.equal(delOk.status, 200);
    });

    await check('POST /settings/export -> POST /anime/clear(keepUserList:false) -> POST /settings/import roundtrip', async () => {
      const rExp = await apiFetch(rUrl, '/settings/export', { method: 'POST' });
      const nExp = await apiFetch(nUrl, '/settings/export', { method: 'POST' });
      assert.equal(rExp.status, 200);
      assert.equal(nExp.status, 200);
      assert.equal(rExp.json.version, nExp.json.version);
      assert.equal(rExp.json.animes.length, nExp.json.animes.length);
      assert.equal(rExp.json.userList.length, nExp.json.userList.length);

      const wipe = await apiFetch(rUrl, '/anime/clear', { method: 'POST', body: { keepUserList: false } });
      assert.equal(wipe.status, 200);
      assert.equal((await apiFetch(rUrl, '/system/health')).json.database.animeCount, 0);

      const imp = await apiFetch(rUrl, '/settings/import', {
        method: 'POST',
        body: { animes: rExp.json.animes, userList: rExp.json.userList },
      });
      assert.equal(imp.status, 200);
      assert.equal((await apiFetch(rUrl, '/system/health')).json.database.userListCount, 1);
    });

    await check('Settings, window patch, AI settings, seed profile & translation status parity', async () => {
      const [rs, ns] = await Promise.all([apiFetch(rUrl, '/settings'), apiFetch(nUrl, '/settings')]);
      assert.equal(rs.json.theme, ns.json.theme);
      assert.equal(rs.json.language, ns.json.language);
      assert.equal(rs.json.closeBehavior, ns.json.closeBehavior);

      const badTrans = await apiFetch(rUrl, '/settings', { method: 'POST', body: { translation: { url: 'https://evil.example' } } });
      assert.equal(badTrans.status, 400);

      const badWin = await apiFetch(rUrl, '/settings/window', { method: 'PATCH', body: { closeBehavior: 'explode' } });
      assert.equal(badWin.status, 400);

      const goodWin = await apiFetch(rUrl, '/settings/window', { method: 'PATCH', body: { closeBehavior: 'minimize' } });
      assert.equal(goodWin.status, 200);
      assert.equal(goodWin.json.closeBehavior, 'minimize');

      const postAi = await apiFetch(rUrl, '/settings/ai', {
        method: 'POST',
        body: { provider: 'gemini_flash', model: 'gemini-2.5-flash-lite', url: 'https://generativelanguage.googleapis.com', enabled: true },
      });
      assert.equal(postAi.status, 200);
      const getAi = await apiFetch(rUrl, '/settings/ai');
      assert.equal(getAi.json.enabled, true);
      assert.equal(getAi.json.provider, 'gemini_flash');
      assert.equal(getAi.json.model, 'gemini-2.5-flash-lite');

      const rejectOllama = await apiFetch(rUrl, '/settings/ai', {
        method: 'POST',
        body: { provider: 'ollama', url: 'http://localhost:11434', enabled: true },
      });
      assert.equal(rejectOllama.status, 400);

      const seedAi = await apiFetch(rUrl, '/settings/ai/seed', { method: 'POST' });
      assert.equal(seedAi.status, 200);
      assert.ok(seedAi.json.profile);

      const delAi = await apiFetch(rUrl, '/settings/ai', { method: 'DELETE' });
      assert.equal(delAi.status, 200);
      assert.equal((await apiFetch(rUrl, '/settings/ai')).json.enabled, false);

      const [rt, nt] = await Promise.all([apiFetch(rUrl, '/translation/status'), apiFetch(nUrl, '/translation/status')]);
      assert.equal(rt.status, 200);
      assert.equal(nt.status, 200);
      assert.equal(rt.json.state, 'disabled');
      assert.equal(nt.json.state, 'disabled');

      const [ri, ni] = await Promise.all([apiFetch(rUrl, '/translation/install/status'), apiFetch(nUrl, '/translation/install/status')]);
      assert.equal(ri.json.state, ni.json.state);
    });

    await check('System diagnostics, agents & source-candidates parity', async () => {
      const [rd, nd] = await Promise.all([apiFetch(rUrl, '/system/diagnostics'), apiFetch(nUrl, '/system/diagnostics')]);
      assert.equal(rd.status, 200);
      assert.equal(nd.status, 200);
      assert.equal(rd.json.app, nd.json.app);
      assert.equal(rd.json.scraping.sources.length, nd.json.scraping.sources.length);

      const [ra, na] = await Promise.all([apiFetch(rUrl, '/system/agents'), apiFetch(nUrl, '/system/agents')]);
      assert.equal(ra.json.subagents.length, na.json.subagents.length);

      const [rc, nc] = await Promise.all([apiFetch(rUrl, '/system/source-candidates'), apiFetch(nUrl, '/system/source-candidates')]);
      assert.equal(rc.json.selected.length, nc.json.selected.length);
      assert.equal(rc.json.candidates.length, nc.json.candidates.length);
    });

    console.log(JSON.stringify({ passed: checks.length, checks }, null, 2));
  } finally {
    await stopServer(rustSrv);
    await stopServer(nodeSrv);
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});

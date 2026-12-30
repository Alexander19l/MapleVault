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
const INSTANCE_ID = 'hito1c-parity-001';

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
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'maplevault-hito1c-'));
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

    await check('Startup backup parity (1 initial .sqlite backup on fresh DB)', async () => {
      const [rBackups, nBackups] = await Promise.all([
        apiFetch(rUrl, '/backup/list'),
        apiFetch(nUrl, '/backup/list'),
      ]);
      assert.equal(rBackups.status, 200);
      assert.equal(nBackups.status, 200);
      assert.equal(rBackups.json.length, 1, 'Rust must create 1 startup backup on fresh DB');
      assert.equal(nBackups.json.length, 1, 'Node must create 1 startup backup on fresh DB');
      assert.ok(rBackups.json[0].name.endsWith('.sqlite'));
      assert.ok(rBackups.json[0].sizeBytes > 0);
    });

    await check('GET /chat/capabilities contract parity', async () => {
      const [rCap, nCap] = await Promise.all([
        apiFetch(rUrl, '/chat/capabilities'),
        apiFetch(nUrl, '/chat/capabilities'),
      ]);
      assert.equal(rCap.status, 200);
      assert.equal(nCap.status, 200);
      for (const k of ['assistant', 'categories', 'intents', 'actions', 'safetyPolicy', 'featuredPrompts', 'endpoints']) {
        assert.ok(k in rCap.json, `missing ${k} in Rust capabilities`);
        assert.ok(k in nCap.json, `missing ${k} in Node capabilities`);
      }
      assert.equal(rCap.json.actions.length, 11);
      assert.equal(nCap.json.actions.length, 11);
      assert.equal(rCap.json.intents.length, nCap.json.intents.length);
      assert.equal(rCap.json.categories.length, nCap.json.categories.length);
      assert.equal(rCap.json.featuredPrompts.length, nCap.json.featuredPrompts.length);
    });

    // Seed anime on both servers
    const frierenPayload = {
      external_id: 154587,
      source: 'AniList',
      title: 'Frieren',
      synopsis: 'After defeating the Demon King, an elf mage travels northward.',
      year: 2023,
      season: 'fall',
      status: 'finished',
      type: 'tv',
      episodes: 28,
      score: 9.3,
      popularity: 50000,
      studio: 'Madhouse',
      genres: ['Adventure', 'Fantasy'],
    };
    const [rImp, nImp] = await Promise.all([
      apiFetch(rUrl, '/anime/import', { method: 'POST', body: frierenPayload }),
      apiFetch(nUrl, '/anime/import', { method: 'POST', body: frierenPayload }),
    ]);
    assert.equal(rImp.status, 200);
    assert.equal(nImp.status, 200);
    const rAnimeId = rImp.json.id;
    const nAnimeId = nImp.json.id;

    await check('POST /chat/message validation and conversational intents parity', async () => {
      const [rBad, nBad] = await Promise.all([
        apiFetch(rUrl, '/chat/message', { method: 'POST', body: { message: 123 } }),
        apiFetch(nUrl, '/chat/message', { method: 'POST', body: { message: 123 } }),
      ]);
      assert.equal(rBad.status, 400);
      assert.equal(nBad.status, 400);

      const prompts = [
        { msg: 'hola', check: (r) => assert.ok(r.text.toLowerCase().includes('maple')) },
        { msg: 'ayuda', check: (r) => assert.equal(r.visualData?.type, 'assistant_help') },
        { msg: 'mi catálogo', check: (r) => assert.equal(r.visualData?.type, 'anime_page') },
        { msg: 'busca Frieren', check: (r) => assert.equal(r.visualData?.type, 'anime_page') },
        { msg: 'analiza mi biblioteca', check: (r) => assert.equal(r.visualData?.type, 'stats') },
        { msg: 'me gusta el género fantasía', check: (r) => assert.ok(r.text.toLowerCase().includes('fantas') || r.text.toLowerCase().includes('anotado')) },
        { msg: 'qué géneros me gustan', check: (r) => assert.ok(r.text.toLowerCase().includes('fantasy') || r.text.toLowerCase().includes('fantas')) },
      ];

      for (const p of prompts) {
        const [rRes, nRes] = await Promise.all([
          apiFetch(rUrl, '/chat/message', { method: 'POST', body: { message: p.msg } }),
          apiFetch(nUrl, '/chat/message', { method: 'POST', body: { message: p.msg } }),
        ]);
        assert.equal(rRes.status, 200, `Rust failed on prompt "${p.msg}"`);
        assert.equal(nRes.status, 200, `Node failed on prompt "${p.msg}"`);
        p.check(rRes.json);
        p.check(nRes.json);
      }
    });

    await check('Protected write-action confirmation token lifecycle parity', async () => {
      // Unknown action -> 400
      const [rUnk, nUnk] = await Promise.all([
        apiFetch(rUrl, '/chat/execute-action', { method: 'POST', body: { type: 'drop_table', data: {} } }),
        apiFetch(nUrl, '/chat/execute-action', { method: 'POST', body: { type: 'drop_table', data: {} } }),
      ]);
      assert.equal(rUnk.status, 400);
      assert.equal(nUnk.status, 400);

      // Propose update_score
      const [rProp, nProp] = await Promise.all([
        apiFetch(rUrl, '/chat/message', { method: 'POST', body: { message: 'le doy un 9 de 10 a Frieren' } }),
        apiFetch(nUrl, '/chat/message', { method: 'POST', body: { message: 'le doy un 9 de 10 a Frieren' } }),
      ]);
      assert.equal(rProp.json.action?.type, 'update_score');
      assert.equal(nProp.json.action?.type, 'update_score');
      const rTok1 = rProp.json.action?.confirmToken;
      const nTok1 = nProp.json.action?.confirmToken;
      assert.ok(rTok1 && nTok1);

      // Without token -> rejected
      const [rNoTok, nNoTok] = await Promise.all([
        apiFetch(rUrl, '/chat/execute-action', { method: 'POST', body: { type: 'update_score', data: { animeId: rAnimeId, userScore: 9 } } }),
        apiFetch(nUrl, '/chat/execute-action', { method: 'POST', body: { type: 'update_score', data: { animeId: nAnimeId, userScore: 9 } } }),
      ]);
      assert.equal(rNoTok.status, 200);
      assert.equal(nNoTok.status, 200);
      assert.ok(rNoTok.json.text.toLowerCase().includes('confirmación'));
      assert.ok(nNoTok.json.text.toLowerCase().includes('confirmación'));

      // Wrong action type -> rejected
      const [rMismatch, nMismatch] = await Promise.all([
        apiFetch(rUrl, '/chat/execute-action', { method: 'POST', body: { type: 'delete_anime', data: { animeId: rAnimeId }, confirmToken: rTok1 } }),
        apiFetch(nUrl, '/chat/execute-action', { method: 'POST', body: { type: 'delete_anime', data: { animeId: nAnimeId }, confirmToken: nTok1 } }),
      ]);
      assert.ok(rMismatch.json.text.toLowerCase().includes('no coincide'));
      assert.ok(nMismatch.json.text.toLowerCase().includes('no coincide'));

      // Re-propose and execute with valid token (also attempt payload tampering userScore: 1)
      const [rProp2, nProp2] = await Promise.all([
        apiFetch(rUrl, '/chat/message', { method: 'POST', body: { message: 'le doy un 9 de 10 a Frieren' } }),
        apiFetch(nUrl, '/chat/message', { method: 'POST', body: { message: 'le doy un 9 de 10 a Frieren' } }),
      ]);
      const rTok2 = rProp2.json.action.confirmToken;
      const nTok2 = nProp2.json.action.confirmToken;

      const [rExec, nExec] = await Promise.all([
        apiFetch(rUrl, '/chat/execute-action', { method: 'POST', body: { type: 'update_score', data: { animeId: rAnimeId, userScore: 1 }, confirmToken: rTok2 } }),
        apiFetch(nUrl, '/chat/execute-action', { method: 'POST', body: { type: 'update_score', data: { animeId: nAnimeId, userScore: 1 }, confirmToken: nTok2 } }),
      ]);
      assert.equal(rExec.status, 200);
      assert.equal(nExec.status, 200);
      assert.ok(rExec.json.text.includes('9/10'));
      assert.ok(nExec.json.text.includes('9/10'));

      const [rList, nList] = await Promise.all([apiFetch(rUrl, '/user-list'), apiFetch(nUrl, '/user-list')]);
      assert.equal(rList.json[0].user_score, 9);
      assert.equal(nList.json[0].user_score, 9);

      // Replay token -> rejected
      const [rReplay, nReplay] = await Promise.all([
        apiFetch(rUrl, '/chat/execute-action', { method: 'POST', body: { type: 'update_score', data: {}, confirmToken: rTok2 } }),
        apiFetch(nUrl, '/chat/execute-action', { method: 'POST', body: { type: 'update_score', data: {}, confirmToken: nTok2 } }),
      ]);
      assert.ok(rReplay.json.text.toLowerCase().includes('no es válido') || rReplay.json.text.toLowerCase().includes('expirado'));
      assert.ok(nReplay.json.text.toLowerCase().includes('no es válido') || nReplay.json.text.toLowerCase().includes('expirado'));
    });

    await check('GET/DELETE /chat/history parity', async () => {
      const [rHist, nHist] = await Promise.all([apiFetch(rUrl, '/chat/history'), apiFetch(nUrl, '/chat/history')]);
      assert.equal(rHist.status, 200);
      assert.equal(nHist.status, 200);
      assert.ok(rHist.json.length >= 4);
      assert.equal(rHist.json.length, nHist.json.length);
      assert.ok(rHist.json.some((m) => m.visualData?.type === 'assistant_help'));
      assert.ok(rHist.json.some((m) => m.action?.type === 'update_score'));

      const [rDel, nDel] = await Promise.all([
        apiFetch(rUrl, '/chat/history', { method: 'DELETE' }),
        apiFetch(nUrl, '/chat/history', { method: 'DELETE' }),
      ]);
      assert.equal(rDel.status, 200);
      assert.equal(nDel.status, 200);

      const [rEmpty, nEmpty] = await Promise.all([apiFetch(rUrl, '/chat/history'), apiFetch(nUrl, '/chat/history')]);
      assert.deepEqual(rEmpty.json, []);
      assert.deepEqual(nEmpty.json, []);
    });

    await check('GET/POST /chat/memory/profile and DELETE /chat/memory parity', async () => {
      const [rBefore, nBefore] = await Promise.all([
        apiFetch(rUrl, '/chat/memory/profile'),
        apiFetch(nUrl, '/chat/memory/profile'),
      ]);
      assert.equal(rBefore.status, 200);
      assert.equal(nBefore.status, 200);
      assert.equal(rBefore.json.message, nBefore.json.message);

      const [rGen, nGen] = await Promise.all([
        apiFetch(rUrl, '/chat/memory/profile', { method: 'POST' }),
        apiFetch(nUrl, '/chat/memory/profile', { method: 'POST' }),
      ]);
      assert.equal(rGen.status, 200);
      assert.equal(nGen.status, 200);
      assert.equal(rGen.json.profile.librarySize, nGen.json.profile.librarySize);
      assert.equal(rGen.json.profile.trackedSeries, nGen.json.profile.trackedSeries);
      assert.ok(Array.isArray(rGen.json.profile.inferredGenres));
      assert.equal(rGen.json.profile.inferredGenres.length, nGen.json.profile.inferredGenres.length);

      const [rAfter, nAfter] = await Promise.all([
        apiFetch(rUrl, '/chat/memory/profile'),
        apiFetch(nUrl, '/chat/memory/profile'),
      ]);
      assert.equal(rAfter.json.librarySize, nAfter.json.librarySize);

      const [rClear, nClear] = await Promise.all([
        apiFetch(rUrl, '/chat/memory', { method: 'DELETE' }),
        apiFetch(nUrl, '/chat/memory', { method: 'DELETE' }),
      ]);
      assert.equal(rClear.status, 200);
      assert.equal(nClear.status, 200);

      const [rCleared, nCleared] = await Promise.all([
        apiFetch(rUrl, '/chat/memory/profile'),
        apiFetch(nUrl, '/chat/memory/profile'),
      ]);
      assert.equal(rCleared.json.message, nCleared.json.message);
    });

    await check('GET /chat/actions/history schema parity', async () => {
      const [rAct, nAct] = await Promise.all([
        apiFetch(rUrl, '/chat/actions/history'),
        apiFetch(nUrl, '/chat/actions/history'),
      ]);
      assert.equal(rAct.status, 200);
      assert.equal(nAct.status, 200);
      assert.ok(rAct.json.length >= 5);
      assert.ok(nAct.json.length >= 5);
      const expectedKeys = [
        'id', 'user_prompt', 'detected_intent', 'nlp_engine', 'selected_tool',
        'requires_confirmation', 'execution_status', 'latency_ms', 'error_message', 'created_at',
      ];
      for (const k of expectedKeys) {
        assert.ok(k in rAct.json[0], `missing key ${k} in Rust /chat/actions/history`);
        assert.ok(k in nAct.json[0], `missing key ${k} in Node /chat/actions/history`);
      }
      assert.ok(rAct.json.some((row) => row.detected_intent === 'ACTION_EXECUTION' && row.selected_tool === 'update_score' && row.execution_status === 'SUCCESS'));
    });

    console.log(`Hito 1C Parity OK: ${checks.length}/${checks.length} groups passed`);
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

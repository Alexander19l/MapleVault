import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
const sqlite3 = require(path.resolve('app/backend/node_modules/sqlite3'));

const RUST_BIN = path.resolve('rust/target/release/maplevault-backend');
const NODE_ENTRY = path.resolve('app/backend/dist/server.js');
const API_TOKEN = crypto.randomBytes(24).toString('hex');
const INSTANCE_ID = 'bench-instance-001';

function getFreePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.unref();
    server.on('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const addr = server.address();
      server.close((err) => (err ? reject(err) : resolve(addr.port)));
    });
  });
}

function readRssKb(pid) {
  try {
    const status = fs.readFileSync(`/proc/${pid}/status`, 'utf8');
    const match = status.match(/^VmRSS:\s+(\d+)\s+kB$/m);
    return match ? Number(match[1]) : null;
  } catch {
    return null;
  }
}

function percentile(sorted, p) {
  if (sorted.length === 0) return 0;
  const idx = Math.min(sorted.length - 1, Math.floor(sorted.length * p));
  return sorted[idx];
}

function getDirSizeBytes(dir) {
  let total = 0;
  if (!fs.existsSync(dir)) return 0;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      total += getDirSizeBytes(full);
    } else if (entry.isFile()) {
      total += fs.statSync(full).size;
    }
  }
  return total;
}

async function waitForHealth(baseUrl, timeoutMs = 15000) {
  const start = performance.now();
  while (performance.now() - start < timeoutMs) {
    try {
      const res = await fetch(`${baseUrl}/health`);
      if (res.ok) {
        const elapsedMs = performance.now() - start;
        const body = await res.json();
        return { elapsedMs, body };
      }
    } catch {
      // Retry
    }
    await new Promise((r) => setTimeout(r, 10));
  }
  throw new Error(`Server at ${baseUrl} did not become healthy within ${timeoutMs}ms`);
}

function spawnServer({ name, cmd, args, port, dbPath, instanceId, apiToken }) {
  const logs = [];
  const startedAt = performance.now();
  const child = spawn(cmd, args, {
    env: {
      ...process.env,
      PORT: String(port),
      MAPLEVAULT_HOST: '127.0.0.1',
      MAPLEVAULT_INSTANCE_ID: instanceId,
      MAPLEVAULT_API_TOKEN: apiToken,
      DATABASE_PATH: dbPath,
      NODE_ENV: 'production',
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  child.stdout.on('data', (chunk) => logs.push(chunk.toString()));
  child.stderr.on('data', (chunk) => logs.push(chunk.toString()));
  return { name, child, startedAt, logs, baseUrl: `http://127.0.0.1:${port}`, dbPath };
}

async function stopServer(srv) {
  if (!srv?.child || srv.child.exitCode !== null) return;
  srv.child.kill('SIGTERM');
  await new Promise((resolve) => {
    const timer = setTimeout(() => {
      try {
        srv.child.kill('SIGKILL');
      } catch {}
      resolve();
    }, 3000);
    srv.child.once('exit', () => {
      clearTimeout(timer);
      resolve();
    });
  });
}

async function apiFetch(baseUrl, pathname, options = {}) {
  const headers = {
    ...(options.headers || {}),
  };
  if (options.auth !== false) {
    headers['X-MapleVault-Token'] = API_TOKEN;
  }
  if (options.body && !headers['Content-Type']) {
    headers['Content-Type'] = 'application/json';
  }
  const res = await fetch(`${baseUrl}${pathname}`, {
    method: options.method || 'GET',
    headers,
    body: options.body ? JSON.stringify(options.body) : undefined,
  });
  const text = await res.text();
  let json = null;
  try {
    json = text ? JSON.parse(text) : null;
  } catch {
    json = null;
  }
  return { status: res.status, headers: res.headers, json, text };
}

function buildSampleAnime(i) {
  const genresPool = [['Action', 'Adventure'], ['Drama', 'Fantasy'], ['Sci-Fi', 'Thriller']];
  const seasons = ['winter', 'spring', 'summer', 'fall'];
  return {
    title: `Benchmark Anime ${String(i).padStart(2, '0')}`,
    title_romaji: `Bench Anime ${i}`,
    title_english: `Benchmark Anime EN ${i}`,
    synopsis: `Synopsis for benchmark entry ${i}.`,
    year: 2020 + (i % 5),
    season: seasons[i % seasons.length],
    status: i % 3 === 0 ? 'airing' : 'finished',
    type: 'tv',
    episodes: 12 + (i % 12),
    duration: 24,
    score: Number((7.0 + (i % 30) * 0.1).toFixed(1)),
    popularity: 1000 + i * 100,
    studio: i % 2 === 0 ? 'Madhouse' : 'MAPPA',
    genres: genresPool[i % genresPool.length],
  };
}

async function runParitySuite(rustUrl, nodeUrl) {
  const checks = [];
  const check = async (name, fn) => {
    await fn();
    checks.push({ name, passed: true });
  };

  await check('Unauthenticated GET /anime -> 401', async () => {
    const r = await apiFetch(rustUrl, '/anime', { auth: false });
    const n = await apiFetch(nodeUrl, '/anime', { auth: false });
    assert.equal(r.status, 401);
    assert.equal(n.status, 401);
  });

  await check('GET /health returns ok + instanceId', async () => {
    const r = await apiFetch(rustUrl, '/health', { auth: false });
    const n = await apiFetch(nodeUrl, '/health', { auth: false });
    assert.equal(r.status, 200);
    assert.equal(n.status, 200);
    assert.deepEqual(r.json, n.json);
  });

  await check('Security headers present on responses', async () => {
    const r = await apiFetch(rustUrl, '/health', { auth: false });
    assert.equal(r.headers.get('x-content-type-options'), 'nosniff');
    assert.equal(r.headers.get('x-frame-options'), 'DENY');
  });

  const createdIds = { rust: [], node: [] };
  await check('POST /anime creates 12 records with genres -> 201', async () => {
    for (let i = 1; i <= 12; i++) {
      const payload = buildSampleAnime(i);
      const r = await apiFetch(rustUrl, '/anime', { method: 'POST', body: payload });
      const n = await apiFetch(nodeUrl, '/anime', { method: 'POST', body: payload });
      assert.equal(r.status, 201);
      assert.equal(n.status, 201);
      assert.equal(typeof r.json.id, 'number');
      assert.equal(typeof n.json.id, 'number');
      createdIds.rust.push(r.json.id);
      createdIds.node.push(n.json.id);
    }
  });

  await check('GET /anime?withTotal=true&genre=Action&sort=score parity', async () => {
    const r = await apiFetch(rustUrl, '/anime?withTotal=true&genre=Action&sort=score');
    const n = await apiFetch(nodeUrl, '/anime?withTotal=true&genre=Action&sort=score');
    assert.equal(r.status, 200);
    assert.equal(n.status, 200);
    assert.equal(r.json.total, n.json.total);
    assert.equal(r.json.items.length, n.json.items.length);
    assert.deepEqual(
      r.json.items.map((x) => x.title),
      n.json.items.map((x) => x.title)
    );
    assert.deepEqual(
      r.json.items.map((x) => [...(x.genres || [])].sort()),
      n.json.items.map((x) => [...(x.genres || [])].sort())
    );
  });

  await check('POST /user-list + GET /user-list + PUT /user-list/:id parity', async () => {
    const rPost = await apiFetch(rustUrl, '/user-list', {
      method: 'POST',
      body: { anime_id: createdIds.rust[0], watch_status: 'watching', favorite: 1, user_score: 9, episodes_watched: 3, notes: 'Great' },
    });
    const nPost = await apiFetch(nodeUrl, '/user-list', {
      method: 'POST',
      body: { anime_id: createdIds.node[0], watch_status: 'watching', favorite: 1, user_score: 9, episodes_watched: 3, notes: 'Great' },
    });
    assert.equal(rPost.status, 201);
    assert.equal(nPost.status, 201);

    const rList = await apiFetch(rustUrl, '/user-list?status=watching');
    const nList = await apiFetch(nodeUrl, '/user-list?status=watching');
    assert.equal(rList.status, 200);
    assert.equal(nList.status, 200);
    assert.equal(rList.json.length, 1);
    assert.equal(nList.json.length, 1);
    assert.equal(rList.json[0].title, nList.json[0].title);

    const rPut = await apiFetch(rustUrl, `/user-list/${rList.json[0].id}`, {
      method: 'PUT',
      body: { watch_status: 'completed', favorite: 1, user_score: 10, episodes_watched: 12, notes: 'Done' },
    });
    const nPut = await apiFetch(nodeUrl, `/user-list/${nList.json[0].id}`, {
      method: 'PUT',
      body: { watch_status: 'completed', favorite: 1, user_score: 10, episodes_watched: 12, notes: 'Done' },
    });
    assert.equal(rPut.status, 200);
    assert.equal(nPut.status, 200);
  });

  await check('GET /dashboard/summary miss -> hit cache parity', async () => {
    const r1 = await apiFetch(rustUrl, '/dashboard/summary');
    const r2 = await apiFetch(rustUrl, '/dashboard/summary');
    const n1 = await apiFetch(nodeUrl, '/dashboard/summary');
    const n2 = await apiFetch(nodeUrl, '/dashboard/summary');
    assert.equal(r1.status, 200);
    assert.equal(n1.status, 200);
    assert.equal(r1.headers.get('x-maplevault-cache'), 'miss');
    assert.equal(r2.headers.get('x-maplevault-cache'), 'hit');
    assert.equal(n1.headers.get('x-maplevault-cache'), 'miss');
    assert.equal(n2.headers.get('x-maplevault-cache'), 'hit');
    assert.deepEqual(r1.json.stats, n1.json.stats);
  });

  await check('GET /seasons/summary parity', async () => {
    const r = await apiFetch(rustUrl, '/seasons/summary');
    const n = await apiFetch(nodeUrl, '/seasons/summary');
    assert.equal(r.status, 200);
    assert.equal(n.status, 200);
    assert.deepEqual(r.json.years, n.json.years);
    assert.deepEqual(r.json.countsBySeason, n.json.countsBySeason);
    assert.deepEqual(r.json.comparisons.topGenres, n.json.comparisons.topGenres);
  });

  await check('GET /genres & GET /system/health & GET /chat/capabilities parity', async () => {
    const [rg, ng] = await Promise.all([apiFetch(rustUrl, '/genres'), apiFetch(nodeUrl, '/genres')]);
    assert.deepEqual(rg.json, ng.json);

    const [rh, nh] = await Promise.all([apiFetch(rustUrl, '/system/health'), apiFetch(nodeUrl, '/system/health')]);
    assert.equal(rh.json.status, 'ok');
    assert.equal(nh.json.status, 'ok');
    assert.equal(rh.json.database.animeCount, nh.json.database.animeCount);
    assert.equal(rh.json.database.userListCount, nh.json.database.userListCount);

    const [rc, nc] = await Promise.all([apiFetch(rustUrl, '/chat/capabilities'), apiFetch(nodeUrl, '/chat/capabilities')]);
    assert.equal(rc.status, 200);
    assert.equal(nc.status, 200);
    assert.equal(rc.json.actions.length, nc.json.actions.length);
    assert.equal(rc.json.safetyPolicy.writeActionsRequireToken, true);
    assert.equal(nc.json.safetyPolicy.writeActionsRequireToken, true);
  });

  await check('Cross-runtime HMAC-SHA256 manga page-proxy signature parity', async () => {
    const targetUrl = 'https://uploads.mangadex.org/data/sample/01.png';
    const encodedUrl = Buffer.from(targetUrl, 'utf8').toString('base64url');
    const exp = Date.now() + 60_000;
    const payload = `mangadex.${encodedUrl}.${exp}`;
    const sig = crypto.createHmac('sha256', API_TOKEN).update(payload).digest('base64url');

    const okRes = await apiFetch(
      rustUrl,
      `/manga/online/page-proxy?provider=mangadex&url=${encodeURIComponent(encodedUrl)}&exp=${exp}&sig=${encodeURIComponent(sig)}&verifyOnly=true`,
      { auth: false }
    );
    assert.equal(okRes.status, 200);
    assert.equal(okRes.json.verified, true);
    assert.equal(okRes.json.targetUrl, targetUrl);

    const badRes = await apiFetch(
      rustUrl,
      `/manga/online/page-proxy?provider=mangadex&url=${encodeURIComponent(encodedUrl)}&exp=${exp}&sig=tampered&verifyOnly=true`,
      { auth: false }
    );
    assert.equal(badRes.status, 403);
  });

  await check('DELETE /anime/:id & 404 unknown route parity', async () => {
    const rd = await apiFetch(rustUrl, `/anime/${createdIds.rust[11]}`, { method: 'DELETE' });
    const nd = await apiFetch(nodeUrl, `/anime/${createdIds.node[11]}`, { method: 'DELETE' });
    assert.equal(rd.status, 200);
    assert.equal(nd.status, 200);

    const r404 = await apiFetch(rustUrl, '/does-not-exist');
    const n404 = await apiFetch(nodeUrl, '/does-not-exist');
    assert.equal(r404.status, 404);
    assert.equal(n404.status, 404);
  });

  return checks;
}

async function runLoadTest(baseUrl, pathname, totalRequests = 400, concurrency = 10) {
  const latencies = [];
  let nextIdx = 0;
  let errors = 0;

  // Warmup
  await apiFetch(baseUrl, pathname);

  const startedAt = performance.now();
  async function worker() {
    while (true) {
      const i = nextIdx++;
      if (i >= totalRequests) break;
      const t0 = performance.now();
      const res = await fetch(`${baseUrl}${pathname}`, {
        headers: { 'X-MapleVault-Token': API_TOKEN },
      });
      await res.arrayBuffer();
      const dt = performance.now() - t0;
      if (!res.ok) errors++;
      latencies.push(dt);
    }
  }

  await Promise.all(Array.from({ length: concurrency }, () => worker()));
  const totalMs = performance.now() - startedAt;
  latencies.sort((a, b) => a - b);

  return {
    totalRequests,
    concurrency,
    errors,
    rps: Math.round((totalRequests / totalMs) * 1000),
    p50Ms: Number(percentile(latencies, 0.5).toFixed(2)),
    p95Ms: Number(percentile(latencies, 0.95).toFixed(2)),
    p99Ms: Number(percentile(latencies, 0.99).toFixed(2)),
  };
}

function queryNodeSqlite(dbPath) {
  return new Promise((resolve, reject) => {
    const db = new sqlite3.Database(dbPath, sqlite3.OPEN_READONLY, (err) => {
      if (err) return reject(err);
      db.get(
        "SELECT COUNT(*) as tables FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
        (e1, tRow) => {
          if (e1) return reject(e1);
          db.get('SELECT COUNT(*) as animeCount FROM anime', (e2, aRow) => {
            if (e2) return reject(e2);
            db.get('SELECT COUNT(*) as listCount FROM user_list', (e3, lRow) => {
              db.close();
              if (e3) return reject(e3);
              resolve({ tables: tRow.tables, animeCount: aRow.animeCount, listCount: lRow.listCount });
            });
          });
        }
      );
    });
  });
}

async function main() {
  assert.ok(fs.existsSync(RUST_BIN), `Missing Rust release binary at ${RUST_BIN}`);
  assert.ok(fs.existsSync(NODE_ENTRY), `Missing Node build at ${NODE_ENTRY}`);

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'maplevault-bench-'));
  let rustSrv = null;
  let nodeSrv = null;
  let rustOnNodeDb = null;

  try {
    const [rustPort, nodePort, interopPort] = await Promise.all([
      getFreePort(),
      getFreePort(),
      getFreePort(),
    ]);
    const rustDbPath = path.join(tmpDir, 'rust.sqlite');
    const nodeDbPath = path.join(tmpDir, 'node.sqlite');

    rustSrv = spawnServer({
      name: 'Rust (axum + rusqlite)',
      cmd: RUST_BIN,
      args: [],
      port: rustPort,
      dbPath: rustDbPath,
      instanceId: INSTANCE_ID,
      apiToken: API_TOKEN,
    });
    const rustHealth = await waitForHealth(rustSrv.baseUrl);
    const rustColdStartMs = Number((performance.now() - rustSrv.startedAt).toFixed(2));
    assert.equal(rustHealth.body.instanceId, INSTANCE_ID);

    nodeSrv = spawnServer({
      name: 'Node (express + sqlite3)',
      cmd: process.execPath,
      args: [NODE_ENTRY],
      port: nodePort,
      dbPath: nodeDbPath,
      instanceId: INSTANCE_ID,
      apiToken: API_TOKEN,
    });
    const nodeHealth = await waitForHealth(nodeSrv.baseUrl);
    const nodeColdStartMs = Number((performance.now() - nodeSrv.startedAt).toFixed(2));
    assert.equal(nodeHealth.body.instanceId, INSTANCE_ID);

    const rustRssIdleKb = readRssKb(rustSrv.child.pid);
    const nodeRssIdleKb = readRssKb(nodeSrv.child.pid);

    const parityChecks = await runParitySuite(rustSrv.baseUrl, nodeSrv.baseUrl);

    const rustCatalogBench = await runLoadTest(rustSrv.baseUrl, '/anime?withTotal=true&limit=20', 400, 10);
    const nodeCatalogBench = await runLoadTest(nodeSrv.baseUrl, '/anime?withTotal=true&limit=20', 400, 10);
    const rustDashBench = await runLoadTest(rustSrv.baseUrl, '/dashboard/summary', 400, 10);
    const nodeDashBench = await runLoadTest(nodeSrv.baseUrl, '/dashboard/summary', 400, 10);

    const rustRssLoadKb = readRssKb(rustSrv.child.pid);
    const nodeRssLoadKb = readRssKb(nodeSrv.child.pid);

    await stopServer(rustSrv);
    await stopServer(nodeSrv);

    // Cross-runtime SQLite interoperability check
    const nodeReadsRustDb = await queryNodeSqlite(rustDbPath);
    assert.equal(nodeReadsRustDb.tables, 20);
    assert.equal(nodeReadsRustDb.animeCount, 11);
    assert.equal(nodeReadsRustDb.listCount, 1);

    rustOnNodeDb = spawnServer({
      name: 'Rust on Node DB',
      cmd: RUST_BIN,
      args: [],
      port: interopPort,
      dbPath: nodeDbPath,
      instanceId: INSTANCE_ID,
      apiToken: API_TOKEN,
    });
    await waitForHealth(rustOnNodeDb.baseUrl);
    const rustReadsNodeDb = await apiFetch(rustOnNodeDb.baseUrl, '/system/health');
    assert.equal(rustReadsNodeDb.status, 200);
    assert.equal(rustReadsNodeDb.json.database.animeCount, 11);
    assert.equal(rustReadsNodeDb.json.database.userListCount, 1);
    await stopServer(rustOnNodeDb);

    // Disk footprint comparison
    const rustBinaryBytes = fs.statSync(RUST_BIN).size;
    const nodeDistBytes = getDirSizeBytes(path.resolve('app/backend/dist'));
    const nodeModulesBytes = getDirSizeBytes(path.resolve('app/backend/node_modules'));

    const report = {
      parityChecksPassed: parityChecks.length,
      parityChecks,
      coldStartMs: { rust: rustColdStartMs, node: nodeColdStartMs },
      rssIdleMb: {
        rust: rustRssIdleKb ? Number((rustRssIdleKb / 1024).toFixed(2)) : null,
        node: nodeRssIdleKb ? Number((nodeRssIdleKb / 1024).toFixed(2)) : null,
      },
      rssAfterLoadMb: {
        rust: rustRssLoadKb ? Number((rustRssLoadKb / 1024).toFixed(2)) : null,
        node: nodeRssLoadKb ? Number((nodeRssLoadKb / 1024).toFixed(2)) : null,
      },
      benchmarks: {
        catalogQuery: { rust: rustCatalogBench, node: nodeCatalogBench },
        dashboardCached: { rust: rustDashBench, node: nodeDashBench },
      },
      sqliteInterop: {
        nodeReadsRustDb,
        rustReadsNodeDb: rustReadsNodeDb.json.database,
      },
      footprintMb: {
        rustReleaseBinary: Number((rustBinaryBytes / (1024 * 1024)).toFixed(2)),
        nodeBackendDist: Number((nodeDistBytes / (1024 * 1024)).toFixed(2)),
        nodeBackendModules: Number((nodeModulesBytes / (1024 * 1024)).toFixed(2)),
      },
    };

    console.log(JSON.stringify(report, null, 2));
  } finally {
    await stopServer(rustSrv);
    await stopServer(nodeSrv);
    await stopServer(rustOnNodeDb);
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});

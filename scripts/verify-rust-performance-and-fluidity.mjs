import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '..');
const backendBin = path.join(repoRoot, 'rust', 'target', 'release', 'maplevault-backend');
const distDir = path.join(repoRoot, 'app', 'frontend', 'dist');

const TEST_DIR = '/tmp/mv-perf-audit';
const DB_PATH = path.join(TEST_DIR, 'database.sqlite');
const BACKEND_PORT = 5096;
const FRONTEND_PORT = 5178;
const MOCK_LT_PORT = 5099;
const API_TOKEN = 'perf-audit-token';

const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'application/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.webp': 'image/webp',
  '.woff2': 'font/woff2',
  '.json': 'application/json',
};

function assert(cond, msg) {
  if (!cond) throw new Error(`ASSERTION FAILED: ${msg}`);
}

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

function startStaticServer() {
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      const urlPath = (req.url || '/').split('?')[0];
      let filePath = path.join(distDir, urlPath === '/' ? 'index.html' : urlPath);
      if (!fs.existsSync(filePath) || fs.statSync(filePath).isDirectory()) {
        filePath = path.join(distDir, 'index.html');
      }
      const ext = path.extname(filePath);
      res.writeHead(200, { 'content-type': MIME[ext] || 'application/octet-stream' });
      fs.createReadStream(filePath).pipe(res);
    });
    server.listen(FRONTEND_PORT, '127.0.0.1', () => resolve(server));
  });
}

function startSlowMockLibreTranslate() {
  let translateCalls = 0;
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      if (req.url === '/languages') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify([{ code: 'en', name: 'English', targets: ['es'] }]));
        return;
      }
      if (req.url === '/translate' && req.method === 'POST') {
        translateCalls += 1;
        req.resume();
        setTimeout(() => {
          res.writeHead(200, { 'content-type': 'application/json' });
          res.end(JSON.stringify({ translatedText: 'Sinopsis traducida de prueba con una historia sobre el mundo.' }));
        }, 1200);
        return;
      }
      res.writeHead(404);
      res.end();
    });
    server.listen(MOCK_LT_PORT, '127.0.0.1', () => resolve({ server, getCalls: () => translateCalls }));
  });
}

async function apiFetch(endpoint) {
  const t0 = performance.now();
  const res = await fetch(`http://127.0.0.1:${BACKEND_PORT}${endpoint}`, {
    headers: { 'x-maplevault-token': API_TOKEN },
  });
  const text = await res.text();
  const ms = performance.now() - t0;
  return { status: res.status, ok: res.ok, json: text ? JSON.parse(text) : null, ms, bytes: text.length };
}

async function ensureSnapshotDb() {
  fs.mkdirSync(TEST_DIR, { recursive: true });
  const py = `
import sqlite3, json
src = sqlite3.connect('file:/home/alexander/.local/share/com.maplevault.desktop/database.sqlite?mode=ro', uri=True)
dst = sqlite3.connect('${DB_PATH}')
src.backup(dst)
src.close(); dst.close()
with open('${path.join(TEST_DIR, 'settings.json')}', 'w') as f:
    json.dump({'theme':'ember','language':'es','closeBehavior':'minimize','translation':{'enabled':True,'autoStart':False,'provider':'libretranslate','url':'http://localhost:${MOCK_LT_PORT}','apiKey':'','timeoutMs':5000,'cacheEnabled':True,'translateSynopsis':True,'translateGenres':True,'translateStatuses':True}}, f)
`;
  await new Promise((resolve, reject) => {
    const p = spawn('python3', ['-c', py], { stdio: 'inherit' });
    p.on('exit', (code) => (code === 0 ? resolve() : reject(new Error(`Snapshot failed: ${code}`))));
  });
}

async function waitHealth() {
  for (let i = 0; i < 60; i++) {
    try {
      const r = await fetch(`http://127.0.0.1:${BACKEND_PORT}/health`);
      if (r.ok) return;
    } catch { /* retry */ }
    await sleep(100);
  }
  throw new Error('Backend did not become healthy');
}

async function main() {
  assert(fs.existsSync(backendBin), `Missing backend binary: ${backendBin}`);
  assert(fs.existsSync(path.join(distDir, 'index.html')), `Missing frontend dist: ${distDir}`);

  await ensureSnapshotDb();
  const mockLt = await startSlowMockLibreTranslate();
  const staticSrv = await startStaticServer();
  const backend = spawn(backendBin, [], {
    env: {
      ...process.env,
      PORT: String(BACKEND_PORT),
      MAPLEVAULT_HOST: '127.0.0.1',
      MAPLEVAULT_API_TOKEN: API_TOKEN,
      DATABASE_PATH: DB_PATH,
      MAPLEVAULT_DATA_DIR: TEST_DIR,
      LIBRETRANSLATE_URL: `http://localhost:${MOCK_LT_PORT}`,
      LIBRETRANSLATE_ENABLED: 'true',
    },
    stdio: ['ignore', 'ignore', 'pipe'],
  });

  let browser = null;
  try {
    await waitHealth();

    console.log('=== [1] Backend API Latency (with 1200ms simulated slow LibreTranslate) ===');
    const endpoints = [
      ['/anime?limit=36&offset=0&withTotal=true&includeSynopsis=false', 25],
      ['/anime?limit=36&offset=36&withTotal=true&includeSynopsis=false', 25],
      ['/anime?limit=36&offset=0&withTotal=true&year=2025&season=winter&sort=popularity', 25],
      ['/seasons/summary', 25],
      ['/dashboard/summary', 30],
      ['/user-list', 20],
      ['/recommendations', 30],
      ['/anime/1?deferTranslation=1', 20],
      ['/anime/50?deferTranslation=1', 20],
    ];
    for (const [ep, budget] of endpoints) {
      const r1 = await apiFetch(ep);
      const r2 = await apiFetch(ep);
      assert(r1.ok && r2.ok, `Endpoint failed: ${ep}`);
      console.log(`  ${ep.padEnd(82)} | 1st=${r1.ms.toFixed(1)}ms | 2nd=${r2.ms.toFixed(1)}ms | ${r1.bytes}B`);
      assert(r2.ms < budget, `Expected ${ep} 2nd call < ${budget}ms, got ${r2.ms.toFixed(1)}ms`);
    }
    assert(mockLt.getCalls() === 0, `Deferred/list endpoints unexpectedly called LibreTranslate ${mockLt.getCalls()} times!`);
    console.log('  PASS: Zero blocking LibreTranslate calls during catalog/dashboard/seasons/deferTranslation!');

    // Find an anime with an uncached English synopsis to verify deferTranslation returns pending immediately
    const listRes = await apiFetch('/anime?limit=20&offset=0&withTotal=true&includeSynopsis=true');
    const sampleEnglish = (listRes.json?.items || []).find((a) => (a.synopsis || '').length > 80);
    if (sampleEnglish) {
      const def = await apiFetch(`/anime/${sampleEnglish.id}?deferTranslation=1`);
      console.log(`  Deferred ficha id=${sampleEnglish.id} (${sampleEnglish.title}): ${def.ms.toFixed(1)}ms, status=${def.json?.translation?.synopsisStatus}`);
      assert(def.ms < 30, `Deferred ficha too slow: ${def.ms.toFixed(1)}ms`);
      assert(
        ['pending', 'cached', 'spanish_source', 'disabled'].includes(def.json?.translation?.synopsisStatus),
        `Unexpected synopsisStatus: ${def.json?.translation?.synopsisStatus}`
      );
    }

    console.log('\n=== [2] Headless Chrome Live Fluidity & Modal Speed ===');
    browser = await chromium.launch({
      executablePath: '/usr/bin/google-chrome',
      headless: true,
      args: ['--no-sandbox', '--disable-dev-shm-usage'],
    });
    const context = await browser.newContext({ viewport: { width: 1366, height: 860 } });
    const page = await context.newPage();

    const consoleErrors = [];
    const failedApi = [];
    page.on('pageerror', (err) => {
      consoleErrors.push(`pageerror: ${err.message}`);
      console.error('  [PAGEERROR]', err.message);
    });
    page.on('console', (msg) => {
      if (msg.type() === 'error') {
        consoleErrors.push(msg.text());
        console.error('  [CONSOLE ERROR]', msg.text());
      }
    });
    page.on('response', (res) => {
      if (res.url().startsWith(`http://127.0.0.1:${BACKEND_PORT}`) && res.status() >= 400) {
        failedApi.push(`${res.status()} ${res.url()}`);
      }
    });

    await page.addInitScript(({ port, token }) => {
      window.electronAPI = {
        backend: { getConfig: async () => ({ baseUrl: `http://127.0.0.1:${port}`, token }) },
        closeBehavior: { get: async () => 'ask', set: async () => 'ask' },
        isMaximized: async () => false,
        minimize: async () => {},
        maximize: async () => {},
        close: async () => {},
        startup: { get: async () => ({ supported: false, enabled: false }) },
      };
    }, { port: BACKEND_PORT, token: API_TOKEN });

    const navStart = performance.now();
    await page.goto(`http://127.0.0.1:${FRONTEND_PORT}/`, { waitUntil: 'networkidle' });
    console.log(`  Home loaded in ${Math.round(performance.now() - navStart)} ms`);
    const bodyText = await page.evaluate(() => document.body.innerText.slice(0, 200));
    console.log(`  Body preview: ${JSON.stringify(bodyText)}`);

    // Check zero backdrop-blur on active DOM
    const blurCount = await page.evaluate(() => {
      let c = 0;
      for (const el of document.querySelectorAll('*')) {
        const bf = getComputedStyle(el).backdropFilter;
        if (bf && bf !== 'none') c += 1;
      }
      return c;
    });
    console.log(`  Active backdrop-filter nodes on Home: ${blurCount}`);

    // Navigate to Catalog
    const catStart = performance.now();
    await page.getByRole('button', { name: /Catálogo/i }).first().click();
    await page.waitForSelector('h3[title]', { timeout: 5000 });
    const catMs = Math.round(performance.now() - catStart);
    const cardCount1 = await page.locator('h3[title]').count();
    console.log(`  Catalog first render: ${catMs} ms (${cardCount1} cards)`);
    assert(cardCount1 >= 10, `Expected >=10 catalog cards, got ${cardCount1}`);

    // Wait briefly so initial cover image decodes settle before benchmarking card clicks
    await sleep(500);

    // Measure both in-page DOM modal open latency (pointerdown -> [role="dialog"] h2) and Playwright total time
    const modalDomTimes = [];
    const modalTotalTimes = [];
    const totalCards = Math.min(cardCount1, 20);
    const pickedIndices = [0, 3, 7, 11, 15].filter((i) => i < totalCards);
    for (let k = 0; k < pickedIndices.length; k++) {
      const idx = pickedIndices[k];
      const cardTitle = page.locator('h3[title]').nth(idx);
      const label = await cardTitle.getAttribute('title');
      await page.evaluate(() => {
        window.__modalDomMs = null;
        window.__modalStart = 0;
        const onDown = () => {
          window.__modalStart = performance.now();
          document.removeEventListener('pointerdown', onDown, true);
        };
        document.addEventListener('pointerdown', onDown, true);
        const obs = new MutationObserver(() => {
          if (document.querySelector('[role="dialog"] h2')) {
            window.__modalDomMs = Math.round(performance.now() - window.__modalStart);
            obs.disconnect();
          }
        });
        obs.observe(document.body, { childList: true, subtree: true });
      });
      const t0 = performance.now();
      await cardTitle.click();
      await page.waitForSelector('[role="dialog"] h2', { timeout: 3000 });
      const totalMs = Math.round(performance.now() - t0);
      const domMs = await page.evaluate(() => window.__modalDomMs ?? -1);
      modalTotalTimes.push(totalMs);
      modalDomTimes.push(domMs);
      console.log(`  Ficha #${idx} "${label}" | in-page DOM=${domMs}ms | click+wait=${totalMs}ms`);
      assert(domMs >= 0 && domMs < 150, `In-page modal DOM open too slow for "${label}": ${domMs}ms`);
      const budget = k === 0 ? 400 : 250;
      assert(totalMs < budget, `Modal "${label}" click+wait took too long: ${totalMs}ms (budget ${budget}ms)`);
      await page.keyboard.press('Escape');
      await page.waitForSelector('[role="dialog"]', { state: 'detached', timeout: 2000 });
    }
    const sortedDom = [...modalDomTimes].sort((a, b) => a - b);
    const sortedTotal = [...modalTotalTimes].sort((a, b) => a - b);
    console.log(`  Modal median in-page DOM: ${sortedDom[Math.floor(sortedDom.length / 2)]} ms | median click+wait: ${sortedTotal[Math.floor(sortedTotal.length / 2)]} ms`);

    // Scroll to trigger infinite load
    await page.evaluate(() => {
      const scroller = Array.from(document.querySelectorAll('main, div')).find(
        (el) => el.scrollHeight > el.clientHeight + 200 && getComputedStyle(el).overflowY !== 'visible'
      );
      if (scroller) scroller.scrollTop = scroller.scrollHeight;
    });
    await sleep(800);
    const cardCount2 = await page.locator('h3[title]').count();
    console.log(`  Catalog after scroll: ${cardCount2} cards (delta +${cardCount2 - cardCount1})`);

    // Check loaded cover images
    const imgStats = await page.evaluate(() => {
      const imgs = Array.from(document.querySelectorAll('img')).slice(0, 36);
      const loaded = imgs.filter((i) => i.complete && i.naturalWidth > 0).length;
      const broken = imgs.filter((i) => i.complete && i.naturalWidth === 0).map((i) => i.src);
      return { total: imgs.length, loaded, broken };
    });
    console.log(`  Catalog images: ${imgStats.loaded}/${imgStats.total} loaded, ${imgStats.broken.length} broken`);

    // Navigate to Seasons
    const seaStart = performance.now();
    await page.getByRole('button', { name: /Temporadas/i }).first().click();
    await sleep(500);
    const seaMs = Math.round(performance.now() - seaStart);
    const seasonCards = await page.locator('h3[title]').count();
    console.log(`  Seasons view: ${seaMs} ms (${seasonCards} cards)`);

    // Check no wildcard transition rule remains
    const wildcardTransition = await page.evaluate(() => {
      const el = document.createElement('div');
      document.body.appendChild(el);
      const dur = getComputedStyle(el).transitionDuration;
      el.remove();
      return dur;
    });
    console.log(`  Plain div transitionDuration: ${wildcardTransition}`);
    assert(wildcardTransition === '0s', `Unexpected global wildcard transition: ${wildcardTransition}`);

    // Filter out benign external font/image warnings if offline; enforce zero failed local API calls
    console.log(`  Failed local API calls: ${failedApi.length}`);
    console.log(`  Console errors: ${consoleErrors.length}`);
    if (failedApi.length) console.log('   ', failedApi);
    if (consoleErrors.length) console.log('   ', consoleErrors.slice(0, 5));
    assert(failedApi.length === 0, `Local API failures: ${failedApi.join(', ')}`);

    console.log('\n=== SUMMARY: FLUIDITY & PERFORMANCE AUDIT PASSED ===');
  } finally {
    if (browser) await browser.close();
    backend.kill('SIGTERM');
    await sleep(300);
    staticSrv.close();
    mockLt.server.close();
    if (fs.existsSync(TEST_DIR)) fs.rmSync(TEST_DIR, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error('\nERROR:', err);
  process.exit(1);
});

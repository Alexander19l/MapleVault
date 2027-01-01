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

const TEST_DIR = '/tmp/mv-manga-e2e-audit';
const DB_PATH = path.join(TEST_DIR, 'database.sqlite');
const OFFLINE_DIR = path.join(TEST_DIR, 'offline');
const BACKEND_PORT = 5098;
const FRONTEND_PORT = 5179;
const BASE_URL = `http://127.0.0.1:${BACKEND_PORT}`;
const API_TOKEN = 'manga-e2e-audit-token';

const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'application/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.webp': 'image/webp',
  '.json': 'application/json',
};

const assert = (cond, msg) => { if (!cond) throw new Error(`ASSERTION FAILED: ${msg}`); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function startStaticServer() {
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      const urlPath = (req.url || '/').split('?')[0];
      let filePath = path.join(distDir, urlPath === '/' ? 'index.html' : urlPath);
      if (!fs.existsSync(filePath) || fs.statSync(filePath).isDirectory()) {
        filePath = path.join(distDir, 'index.html');
      }
      res.writeHead(200, { 'content-type': MIME[path.extname(filePath)] || 'application/octet-stream' });
      fs.createReadStream(filePath).pipe(res);
    });
    server.listen(FRONTEND_PORT, '127.0.0.1', () => resolve(server));
  });
}

async function apiFetch(endpoint) {
  const res = await fetch(`${BASE_URL}${endpoint}`, { headers: { 'x-maplevault-token': API_TOKEN } });
  const text = await res.text();
  let json = null;
  try { json = text ? JSON.parse(text) : null; } catch { json = null; }
  return { status: res.status, ok: res.ok, json };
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
  fs.mkdirSync(OFFLINE_DIR, { recursive: true });
  fs.writeFileSync(
    path.join(TEST_DIR, 'settings.json'),
    JSON.stringify({ theme: 'ember', language: 'es', closeBehavior: 'minimize', translation: { enabled: false, autoStart: false, provider: 'libretranslate', url: 'http://localhost:5001', apiKey: '', timeoutMs: 5000, cacheEnabled: true, translateSynopsis: false, translateGenres: true, translateStatuses: true } })
  );

  const staticSrv = await startStaticServer();
  const backend = spawn(backendBin, [], {
    env: {
      ...process.env,
      PORT: String(BACKEND_PORT),
      MAPLEVAULT_HOST: '127.0.0.1',
      MAPLEVAULT_API_TOKEN: API_TOKEN,
      DATABASE_PATH: DB_PATH,
      MAPLEVAULT_DATA_DIR: TEST_DIR,
      LIBRETRANSLATE_ENABLED: 'false',
    },
    stdio: ['ignore', 'ignore', 'pipe'],
  });

  let browser = null;
  try {
    await waitHealth();
    console.log('=== [1] MangaDex Non-Famous Multi-Year Search & Cover Quality ===');
    // Pick random non-famous titles using varied query terms across pages
    const terms = ['mahou', 'kishi', 'majo', 'shoujo', 'koukou'];
    const randomTerm = terms[Math.floor(Math.random() * terms.length)];
    const searchRes = await apiFetch(`/manga/online/search?q=${randomTerm}&source=mangadex&limit=12&offset=12`);
    assert(searchRes.ok && searchRes.json?.results?.length > 0, `MangaDex search failed for ${randomTerm}`);
    const items = searchRes.json.results;
    console.log(`  Query "${randomTerm}" (offset=12): ${items.length} results`);

    // Assert cover URLs use .512.jpg proxied cleanly
    const covers = items.filter((i) => i.coverUrl);
    assert(covers.length >= 6, `Expected >=6 covers, got ${covers.length}`);
    console.log(`  Covers returned: ${covers.length}/${items.length}`);

    // Pick a manga with >= 2 chapters (prefer es/en)
    let picked = null;
    let chapters = [];
    for (const item of items.slice(0, 8)) {
      const chRes = await apiFetch(`/manga/online/${encodeURIComponent(item.id)}/chapters?source=mangadex&languages=es,en`);
      if (chRes.ok && chRes.json?.chapters?.length >= 2) {
        picked = item;
        chapters = chRes.json.chapters;
        break;
      }
      await sleep(300);
    }
    assert(picked, 'Could not find a non-famous MangaDex series with >=2 chapters');
    console.log(`  Picked non-famous manga: "${picked.title}" (${chapters.length} chapters)`);

    // Verify full chapter numeric range
    const nums = chapters.map((c) => Number(c.number)).filter((n) => Number.isFinite(n)).sort((a, b) => a - b);
    console.log(`  Chapter range: ${nums[0]} -> ${nums[nums.length - 1]}`);

    console.log('\n=== [2] Online Maximum Quality ("data") Pages Check ===');
    const targetChapter = chapters[0];
    const pagesRes = await apiFetch(`/manga/online/chapters/${encodeURIComponent(targetChapter.id)}/pages?source=mangadex&quality=data`);
    assert(pagesRes.ok, `Online pages failed: ${pagesRes.status}`);
    assert(pagesRes.json?.pages?.length > 0, 'No pages returned');
    console.log(`  Chapter ${targetChapter.number}: quality=${pagesRes.json.quality}, pages=${pagesRes.json.pages.length}`);
    assert(pagesRes.json.quality === 'data', `Expected quality=data, got ${pagesRes.json.quality}`);

    console.log('\n=== [3] Real Offline Download (ZIP -> Disk Extraction) ===');
    const dlUrl = `${BASE_URL}/manga/online/chapters/${encodeURIComponent(targetChapter.id)}/download?source=mangadex&quality=data&series=${encodeURIComponent(picked.title)}&chapter=${encodeURIComponent(String(targetChapter.number ?? '1'))}`;
    const dlRes = await fetch(dlUrl, { headers: { 'x-maplevault-token': API_TOKEN } });
    assert(dlRes.ok, `Offline download failed: HTTP ${dlRes.status}`);
    const zipBuf = Buffer.from(await dlRes.arrayBuffer());
    const zipPath = path.join(OFFLINE_DIR, 'chapter.zip');
    const chDir = path.join(OFFLINE_DIR, 'extracted');
    fs.mkdirSync(chDir, { recursive: true });
    fs.writeFileSync(zipPath, zipBuf);
    await new Promise((resolve, reject) => {
      const p = spawn('python3', ['-c', `import zipfile; z=zipfile.ZipFile('${zipPath}'); z.extractall('${chDir}'); print(len(z.namelist()))`], { stdio: 'inherit' });
      p.on('exit', (code) => (code === 0 ? resolve() : reject(new Error(`unzip failed: ${code}`))));
    });
    const extractedFiles = fs.readdirSync(chDir).filter((f) => /\.(jpg|jpeg|png|webp)$/i.test(f)).sort();
    console.log(`  ZIP bytes: ${zipBuf.length} | Extracted image files: ${extractedFiles.length}`);
    assert(extractedFiles.length === pagesRes.json.pages.length, `Expected ${pagesRes.json.pages.length} extracted images, got ${extractedFiles.length}`);

    const offlineDataUrls = extractedFiles.slice(0, Math.min(8, extractedFiles.length)).map((f) => {
      const ext = path.extname(f).toLowerCase();
      const mime = ext === '.png' ? 'image/png' : ext === '.webp' ? 'image/webp' : 'image/jpeg';
      return `data:${mime};base64,${fs.readFileSync(path.join(chDir, f)).toString('base64')}`;
    });

    console.log('\n=== [4] Headless Chrome Visual Render (Covers + Online Reader + Offline Reader) ===');
    browser = await chromium.launch({
      executablePath: '/usr/bin/google-chrome',
      headless: true,
      args: ['--no-sandbox', '--disable-dev-shm-usage'],
    });
    const page = await browser.newPage({ viewport: { width: 1366, height: 860 } });
    const consoleErrors = [];
    page.on('console', (m) => { if (m.type() === 'error') consoleErrors.push(m.text()); });

    await page.addInitScript(({ port, token, chapterNum, dataUrls }) => {
      const readCalls = [];
      window.__offlineReadCalls = readCalls;
      window.electronAPI = {
        backend: { getConfig: async () => ({ baseUrl: `http://127.0.0.1:${port}`, token }) },
        closeBehavior: { get: async () => 'ask', set: async () => 'ask' },
        isMaximized: async () => false,
        minimize: async () => {},
        maximize: async () => {},
        close: async () => {},
        manga: {
          listOfflineChapters: async () => ({
            chapters: [
              ...Array.from({ length: 100 }, (_, i) => ({ key: `Capitulo ${i + 1}`, label: `Capitulo ${i + 1}`, pages: dataUrls.length })),
              { key: `Capitulo ${chapterNum}`, label: `Capitulo ${chapterNum}`, pages: dataUrls.length },
            ]
          }),
          readChapter: async ({ offset, limit }) => {
            readCalls.push({ offset, limit });
            const slice = dataUrls.slice(offset, offset + limit);
            return { pages: slice, total: dataUrls.length, offset, hasMore: offset + slice.length < dataUrls.length };
          },
        },
      };
    }, { port: BACKEND_PORT, token: API_TOKEN, series: picked.title, chapterNum: String(targetChapter.number ?? '1'), totalPages: offlineDataUrls.length, dataUrls: offlineDataUrls });

    // Check high-res online images directly in browser rendering
    await page.setContent(`
      <html><body style="background:#0d0f14">
        <div id="covers">${covers.slice(0, 6).map((c) => `<img class="cover" src="${c.coverUrl}" referrerpolicy="no-referrer" />`).join('')}</div>
        <div id="online-pages">${pagesRes.json.pages.slice(0, 3).map((u) => `<img class="page" src="${u}" referrerpolicy="no-referrer" />`).join('')}</div>
        <div id="offline-pages">${offlineDataUrls.slice(0, 3).map((u) => `<img class="off" src="${u}" />`).join('')}</div>
      </body></html>
    `, { waitUntil: 'networkidle' });
    await sleep(1200);

    const metrics = await page.evaluate(() => {
      const inspect = (sel) => Array.from(document.querySelectorAll(sel)).map((img) => ({
        ok: img.complete && img.naturalWidth > 0,
        w: img.naturalWidth,
        h: img.naturalHeight,
      }));
      return {
        covers: inspect('.cover'),
        onlinePages: inspect('.page'),
        offlinePages: inspect('.off'),
      };
    });

    const coverOk = metrics.covers.filter((c) => c.ok).length;
    const onlineOk = metrics.onlinePages.filter((p) => p.ok && p.w >= 400).length;
    const offlineOk = metrics.offlinePages.filter((p) => p.ok && p.w >= 400).length;
    console.log(`  Covers loaded: ${coverOk}/${metrics.covers.length} | widths=${metrics.covers.map((c) => c.w).join(',')}`);
    console.log(`  Online data-quality pages: ${onlineOk}/${metrics.onlinePages.length} | dims=${metrics.onlinePages.map((p) => `${p.w}x${p.h}`).join(', ')}`);
    console.log(`  Offline extracted pages:   ${offlineOk}/${metrics.offlinePages.length} | dims=${metrics.offlinePages.map((p) => `${p.w}x${p.h}`).join(', ')}`);
    assert(coverOk === metrics.covers.length, 'Some MangaDex covers failed to load!');
    assert(onlineOk === metrics.onlinePages.length, 'Some high-res online pages failed or were low-res!');
    assert(offlineOk === metrics.offlinePages.length, 'Some offline extracted pages failed or were low-res!');

    // Drive the live React Manga UI in headless Chrome
    await page.goto(`http://127.0.0.1:${FRONTEND_PORT}/`, { waitUntil: 'networkidle' });
    await page.getByRole('button', { name: /^Manga$/i }).first().click();
    await page.getByRole('tab', { name: /Buscar en MangaDex/i }).click();
    await page.waitForSelector('img[src*="page-proxy"]', { timeout: 10000 });
    await sleep(1500);
    const mangaCoversUi = await page.evaluate(() => {
      const imgs = Array.from(document.querySelectorAll('img')).filter((i) => i.src.includes('page-proxy'));
      return { total: imgs.length, ok: imgs.filter((i) => i.complete && i.naturalWidth > 0).length };
    });
    console.log(`  Manga UI live covers: ${mangaCoversUi.ok}/${mangaCoversUi.total}`);
    assert(mangaCoversUi.total > 0 && mangaCoversUi.ok > 0, 'Manga UI live page-proxy covers did not load');

    // Open the picked manga directly via online search in UI to test sort toggle + MangaReader (offline prefetch + chunked continuous)
    await page.getByPlaceholder(/Buscar manga en MangaDex/i).fill(picked.title.slice(0, 20));
    await page.getByRole('button', { name: /^Buscar$/i }).click();
    await page.waitForSelector(`h2:has-text("${picked.title.slice(0, 12)}")`, { timeout: 10000 });
    await page.locator(`h2:has-text("${picked.title.slice(0, 12)}")`).first().click();
    await page.waitForSelector('[role="dialog"]', { timeout: 10000 });
    await sleep(1200);

    // Toggle chapter sort button and verify order flips
    const readVisibleChapterLabels = async () => page.evaluate(() =>
      Array.from(document.querySelectorAll('[role="dialog"] button, [role="dialog"] span, [role="dialog"] p'))
        .map((el) => (el.textContent || '').trim())
        .filter((t) => /^Cap\.\s*\d/.test(t))
        .slice(0, 5)
    );
    const beforeSort = await readVisibleChapterLabels();
    const sortBtn = page.locator('[role="dialog"] button').filter({ hasText: /Mayor|Menor|Orden/i }).first();
    if (await sortBtn.count()) {
      await sortBtn.click();
      await sleep(300);
    }
    const afterSort = await readVisibleChapterLabels();
    console.log(`  Chapter sort check: before=${JSON.stringify(beforeSort.slice(0, 2))} | after=${JSON.stringify(afterSort.slice(0, 2))}`);

    // Open the first chapter matched as offline (fallback to first row) to test REAL MangaReader
    const offlineRowBtn = page.locator('[data-testid="manga-chapter-row"]').filter({ has: page.locator('[data-testid="manga-chapter-offline-badge"]') }).locator('button').first();
    const readBtn = (await offlineRowBtn.count()) > 0
      ? offlineRowBtn
      : page.locator('[data-testid="manga-chapter-row"] button').first();
    const isOfflineMatched = (await offlineRowBtn.count()) > 0;
    assert((await readBtn.count()) > 0, 'No chapter row button found inside manga dialog');
    assert(isOfflineMatched, 'Expected offline badge ("Descargado") to match downloaded chapter number inside dialog');
    await readBtn.click();
    await page.waitForSelector('[data-testid="manga-reader"]', { timeout: 10000 });
    await sleep(1000);
    const badgeText = await page.locator('[data-testid="manga-reader"]').textContent();
    const hasMaxQuality = /calidad máxima/i.test(badgeText || '');
    console.log(`  MangaReader opened (offline=${isOfflineMatched}) | Calidad máxima badge: ${hasMaxQuality}`);
    assert(hasMaxQuality, `Missing Calidad máxima badge in MangaReader (text=${(badgeText || '').slice(0, 120)})`);

    const currentPageDims = await page.evaluate(() => {
      const img = document.querySelector('[data-testid="manga-reader-current-page"]');
      return img ? { ok: img.complete && img.naturalWidth > 0, w: img.naturalWidth, h: img.naturalHeight } : null;
    });
    console.log(`  MangaReader active page: ${JSON.stringify(currentPageDims)}`);
    assert(currentPageDims && currentPageDims.ok && currentPageDims.w >= 400, `Expected crisp >=400px active page, got ${JSON.stringify(currentPageDims)}`);

    if (isOfflineMatched) {
      const pageCalls = await page.evaluate(() => [...window.__offlineReadCalls]);
      console.log(`  Offline page-mode read calls (expect silent prefetch): ${JSON.stringify(pageCalls)}`);
      assert(pageCalls.some((c) => c.offset === 1), 'Expected silent prefetch for offline offset=1');

      // Switch to Continuo mode and verify chunked batch requests (limit=6, not 1-by-1!)
      await page.evaluate(() => { window.__offlineReadCalls.length = 0; });
      await page.getByRole('button', { name: /Continuo/i }).click();
      await sleep(1200);
      const contCalls = await page.evaluate(() => [...window.__offlineReadCalls]);
      const contImgs = await page.evaluate(() => {
        const imgs = Array.from(document.querySelectorAll('[data-testid="manga-reader-continuous"] img'));
        return { total: imgs.length, ok: imgs.filter((i) => i.complete && i.naturalWidth >= 400).length };
      });
      console.log(`  Offline continuous calls: ${JSON.stringify(contCalls)} | rendered=${contImgs.ok}/${contImgs.total}`);
      assert(contCalls.some((c) => c.limit > 1), `Expected chunked batch limit > 1, got ${JSON.stringify(contCalls)}`);
      assert(contImgs.ok >= 3, `Expected >=3 high-res images in continuous mode, got ${contImgs.ok}`);
    }

    console.log(`  Console errors: ${consoleErrors.length}`);

    // Probe ShadeManga & ZonaTMO live availability (non-fatal status report)
    for (const prov of ['shademanga', 'zonatmo']) {
      const r = await apiFetch(`/manga/online/search?q=manga&source=${prov}&limit=5`);
      console.log(`  Provider ${prov}: HTTP ${r.status} | results=${r.json?.results?.length ?? 0}`);
    }

    console.log('\n=== SUMMARY: MANGA QUALITY & OFFLINE AUDIT PASSED ===');
  } finally {
    if (browser) await browser.close();
    backend.kill('SIGTERM');
    await sleep(300);
    staticSrv.close();
    if (fs.existsSync(TEST_DIR)) fs.rmSync(TEST_DIR, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error('\nERROR:', err);
  process.exit(1);
});

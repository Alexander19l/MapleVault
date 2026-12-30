#!/usr/bin/env node
/**
 * Live visual verification of manga cover images (naturalWidth > 0) + quality=data pages
 * + real disk chapter download & offline read-back across ALL 3 providers:
 * MangaDex, ZonaTMO, and ShadeManga (3 varied mangas each = 9 mangas total).
 */
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '..');
const backendBin = path.join(repoRoot, 'rust/target/release/maplevault-backend');
const PORT = 5500 + Math.floor(Math.random() * 300);
const BASE_URL = `http://127.0.0.1:${PORT}`;
const TOKEN = 'mv-manga-visual-test-token-2026';
const DATA_DIR = '/tmp/mv-manga-visual-offline';

fs.rmSync(DATA_DIR, { recursive: true, force: true });
fs.mkdirSync(DATA_DIR, { recursive: true });

async function api(route, opts = {}, timeoutMs = 25000) {
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), timeoutMs);
  try {
    const res = await fetch(`${BASE_URL}${route}`, {
      ...opts,
      signal: ctrl.signal,
      headers: { 'X-MapleVault-Token': TOKEN, ...(opts.headers || {}) },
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

class CdpClient {
  constructor(wsUrl) {
    this.ws = new WebSocket(wsUrl);
    this.nextId = 1;
    this.pending = new Map();
  }
  async connect() {
    await new Promise((resolve, reject) => {
      this.ws.addEventListener('open', resolve, { once: true });
      this.ws.addEventListener('error', reject, { once: true });
    });
    this.ws.addEventListener('message', (ev) => {
      const msg = JSON.parse(ev.data);
      if (msg.id && this.pending.has(msg.id)) {
        const { resolve, reject } = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        if (msg.error) reject(new Error(msg.error.message));
        else resolve(msg.result);
      }
    });
  }
  send(method, params = {}, sessionId = undefined) {
    const id = this.nextId++;
    const payload = { id, method, params };
    if (sessionId) payload.sessionId = sessionId;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.ws.send(JSON.stringify(payload));
    });
  }
  close() { try { this.ws.close(); } catch {} }
}

async function waitForDevTools(port) {
  for (let i = 0; i < 40; i++) {
    try {
      const r = await fetch(`http://127.0.0.1:${port}/json/version`);
      if (r.ok) return await r.json();
    } catch {}
    await new Promise(r => setTimeout(r, 200));
  }
  throw new Error('Chrome CDP failed');
}

async function main() {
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

  const debugPort = 9600 + Math.floor(Math.random() * 200);
  const chromeDir = '/tmp/mv-chrome-manga-visual';
  fs.rmSync(chromeDir, { recursive: true, force: true });
  fs.mkdirSync(chromeDir, { recursive: true });
  let chrome;
  let browserCdp;

  try {
    await waitBackend();
    const providers = [
      { id: 'mangadex', queries: ['witch', 'garden', 'detective'] },
      { id: 'zonatmo', queries: ['dragon', 'school', 'sword'] },
      { id: 'shademanga', queries: ['magic', 'knight', 'academy'] },
    ];

    const coverItems = [];
    const pageSamples = [];
    const offlineChecks = [];

    for (const p of providers) {
      let picked = [];
      for (const q of p.queries) {
        const res = await api(`/manga/online/search?source=${p.id}&q=${encodeURIComponent(q)}&limit=8`);
        const list = res.json?.results || [];
        const withCover = list.filter(x => x.coverUrl && x.coverUrl.includes('/manga/online/page-proxy'));
        const candidate = withCover[1] || withCover[0] || list[0];
        if (candidate && !picked.some(x => x.id === candidate.id)) {
          picked.push(candidate);
        }
        if (picked.length >= 3) break;
      }
      // Fallback to recent if search returned fewer than 3
      if (picked.length < 3) {
        const rec = await api(`/manga/online/recent?source=${p.id}&limit=12`);
        for (const item of rec.json?.results || []) {
          if (picked.length >= 3) break;
          if (!picked.some(x => x.id === item.id)) picked.push(item);
        }
      }

      console.log(`[${p.id}] selected ${picked.length} mangas`);
      for (const item of picked) {
        coverItems.push({
          provider: p.id,
          id: item.id,
          title: item.title,
          coverUrl: item.coverUrl || '',
          proxied: Boolean(item.coverUrl && item.coverUrl.includes('/manga/online/page-proxy')),
        });
      }

      // Test chapters + pages (quality=data) + real ZIP download on first manga with chapters
      let testedOffline = false;
      for (const item of picked) {
        if (testedOffline) break;
        const chRes = await api(`/manga/online/${encodeURIComponent(item.id)}/chapters?source=${p.id}`);
        const chapters = chRes.json?.chapters || [];
        if (chapters.length === 0) continue;
        const ch = chapters[0];
        const pgRes = await api(`/manga/online/chapters/${encodeURIComponent(ch.id)}/pages?source=${p.id}&quality=data`);
        const pages = pgRes.json?.pages || [];
        if (pages.length === 0) continue;
        pageSamples.push({
          provider: p.id,
          manga: item.title,
          chapter: ch.number ?? ch.id,
          quality: pgRes.json?.quality,
          pageCount: pages.length,
          firstPage: pages[0],
        });

        // Real ZIP download check for offline reading
        const dlRes = await fetch(
          `${BASE_URL}/manga/online/chapters/${encodeURIComponent(ch.id)}/download?source=${p.id}&quality=data&series=${encodeURIComponent(item.title)}&chapter=${encodeURIComponent(String(ch.number ?? '1'))}`,
          { headers: { 'X-MapleVault-Token': TOKEN } }
        );
        if (dlRes.ok) {
          const buf = Buffer.from(await dlRes.arrayBuffer());
          const zipPath = path.join(DATA_DIR, `${p.id}-ch.zip`);
          const extDir = path.join(DATA_DIR, `offline-${p.id}`);
          fs.writeFileSync(zipPath, buf);
          fs.mkdirSync(extDir, { recursive: true });
          let extractedFiles = [];
          try {
            execFileSync('unzip', ['-q', '-o', zipPath, '-d', extDir]);
            extractedFiles = fs.readdirSync(extDir).filter(f => /\.(jpe?g|png|webp|gif)$/i.test(f));
          } catch (e) {
            console.warn(`[${p.id}] unzip check failed: ${e.message}`);
          }
          offlineChecks.push({
            provider: p.id,
            manga: item.title,
            chapter: ch.number ?? ch.id,
            zipBytes: buf.length,
            extractedImages: extractedFiles.length,
            ok: buf.length > 10_000 && extractedFiles.length > 0,
          });
          testedOffline = true;
        }
      }
    }

    // Visually load ALL covers and sample pages inside real headless Chrome
    const html = `<!doctype html><html><body style="background:#0d0f14;color:#fff;font-family:sans-serif">
      <h2>Covers</h2>
      <div id="covers">
        ${coverItems.map((c, i) => `<img data-kind="cover" data-idx="${i}" data-provider="${c.provider}" src="${c.coverUrl}" style="width:120px;height:180px;object-fit:cover;margin:4px" />`).join('')}
      </div>
      <h2>Sample Pages (quality=data)</h2>
      <div id="pages">
        ${pageSamples.map((p, i) => `<img data-kind="page" data-idx="${i}" data-provider="${p.provider}" src="${p.firstPage}" style="width:180px;margin:4px" />`).join('')}
      </div>
    </body></html>`;
    const htmlPath = path.join(DATA_DIR, 'visual-check.html');
    fs.writeFileSync(htmlPath, html);

    chrome = spawn('/usr/bin/google-chrome', [
      '--headless=new',
      '--no-sandbox',
      '--disable-gpu',
      '--disable-dev-shm-usage',
      `--remote-debugging-port=${debugPort}`,
      `--user-data-dir=${chromeDir}`,
      'about:blank',
    ], { stdio: ['ignore', 'ignore', 'ignore'] });
    const ver = await waitForDevTools(debugPort);
    browserCdp = new CdpClient(ver.webSocketDebuggerUrl);
    await browserCdp.connect();
    const { targetId } = await browserCdp.send('Target.createTarget', { url: `file://${htmlPath}` });
    const { sessionId } = await browserCdp.send('Target.attachToTarget', { targetId, flatten: true });
    await browserCdp.send('Runtime.enable', {}, sessionId);
    await new Promise(r => setTimeout(r, 8000));

    const evalRes = await browserCdp.send('Runtime.evaluate', {
      expression: `Array.from(document.querySelectorAll('img')).map(img => ({
        kind: img.dataset.kind,
        idx: Number(img.dataset.idx),
        provider: img.dataset.provider,
        complete: img.complete,
        naturalWidth: img.naturalWidth,
        naturalHeight: img.naturalHeight,
        src: img.currentSrc || img.src
      }))`,
      returnByValue: true,
    }, sessionId);

    const imgResults = evalRes?.result?.value || [];
    const coverResults = imgResults.filter(r => r.kind === 'cover').map(r => ({
      ...coverItems[r.idx],
      loaded: r.complete && r.naturalWidth > 0,
      naturalWidth: r.naturalWidth,
      naturalHeight: r.naturalHeight,
    }));
    const pageResults = imgResults.filter(r => r.kind === 'page').map(r => ({
      ...pageSamples[r.idx],
      loaded: r.complete && r.naturalWidth > 0,
      naturalWidth: r.naturalWidth,
      naturalHeight: r.naturalHeight,
    }));

    const report = { timestamp: new Date().toISOString(), coverResults, pageResults, offlineChecks };
    fs.writeFileSync('/tmp/mv-manga-visual-offline-report.json', JSON.stringify(report, null, 2));

    console.log('\n=== COVERS VISUAL CHECK ===');
    for (const c of coverResults) {
      console.log(`  [${c.loaded ? 'PASS' : 'FAIL'}] ${c.provider.padEnd(11)} proxied=${c.proxied} ${c.naturalWidth}x${c.naturalHeight} | ${c.title.slice(0, 42)}`);
    }
    console.log('\n=== PAGES (quality=data) ===');
    for (const p of pageResults) {
      console.log(`  [${p.loaded ? 'PASS' : 'FAIL'}] ${p.provider.padEnd(11)} q=${p.quality} ${p.naturalWidth}x${p.naturalHeight} pages=${p.pageCount} | ${p.manga.slice(0, 40)}`);
    }
    console.log('\n=== OFFLINE ZIP DOWNLOAD & EXTRACT ===');
    for (const o of offlineChecks) {
      console.log(`  [${o.ok ? 'PASS' : 'FAIL'}] ${o.provider.padEnd(11)} zip=${(o.zipBytes / 1024).toFixed(0)}KB imgs=${o.extractedImages} | ${o.manga.slice(0, 40)}`);
    }

    const coversOk = coverResults.filter(c => c.loaded).length;
    console.log(`\nCovers loaded: ${coversOk}/${coverResults.length}`);
    if (coversOk < coverResults.length) {
      process.exitCode = 1;
    }
  } finally {
    if (browserCdp) browserCdp.close();
    if (chrome) chrome.kill('SIGTERM');
    proc.kill('SIGTERM');
  }
}

main().catch(err => {
  console.error(err);
  process.exit(1);
});

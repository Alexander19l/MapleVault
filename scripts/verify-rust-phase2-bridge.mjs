import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { chromium, expect } from '@playwright/test';

const RUST_BIN = path.resolve('rust/target/release/maplevault-backend');
const BRIDGE_JS_PATH = path.resolve('rust/maplevault-desktop-core/src/tauri_bridge.js');
const CHROME_PATH = '/usr/bin/google-chrome';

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

async function getFreeVitePort() {
  for (let p = 5174; p <= 5179; p += 1) {
    const ok = await new Promise((resolve) => {
      const srv = net.createServer();
      srv.once('error', () => resolve(false));
      srv.listen(p, '127.0.0.1', () => srv.close(() => resolve(true)));
    });
    if (ok) return p;
  }
  throw new Error('No free Vite port in 5174..=5179');
}

async function waitForUrl(url, timeoutMs = 30000) {
  const start = performance.now();
  while (performance.now() - start < timeoutMs) {
    try {
      const res = await fetch(url);
      if (res.ok) return;
    } catch {
      // retry
    }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`Timed out waiting for ${url}`);
}

async function stopProc(proc) {
  if (!proc || proc.exitCode !== null) return;
  proc.kill('SIGTERM');
  await new Promise((resolve) => {
    const t = setTimeout(() => {
      try { proc.kill('SIGKILL'); } catch {}
      resolve();
    }, 3000);
    proc.once('exit', () => { clearTimeout(t); resolve(); });
  });
}

async function main() {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'maplevault-phase2-bridge-'));
  const sessionToken = crypto.randomBytes(24).toString('hex');
  const bridgeJs = fs.readFileSync(BRIDGE_JS_PATH, 'utf8');
  let rustProc = null;
  let viteProc = null;
  let browser = null;
  let rustLogs = '';
  let viteLogs = '';

  try {
    const rustPort = await getFreePort();
    const vitePort = await getFreeVitePort();
    const dbPath = path.join(tmpDir, 'database.sqlite');
    const rustUrl = `http://127.0.0.1:${rustPort}`;
    const viteUrl = `http://127.0.0.1:${vitePort}`;

    // Start live Rust backend WITH mandatory X-MapleVault-Token auth
    rustProc = spawn(RUST_BIN, [], {
      env: {
        ...process.env,
        PORT: String(rustPort),
        MAPLEVAULT_HOST: '127.0.0.1',
        MAPLEVAULT_API_TOKEN: sessionToken,
        DATABASE_PATH: dbPath,
        NODE_ENV: 'test',
      },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    rustProc.stdout.on('data', (c) => (rustLogs += c.toString()));
    rustProc.stderr.on('data', (c) => (rustLogs += c.toString()));
    await waitForUrl(`${rustUrl}/health`);

    // Verify unauthenticated request is rejected with 401
    const unauth = await fetch(`${rustUrl}/anime`);
    assert.equal(unauth.status, 401, 'Rust backend must enforce X-MapleVault-Token');

    // Seed Frieren using token
    const seedRes = await fetch(`${rustUrl}/anime/import`, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        'X-MapleVault-Token': sessionToken,
      },
      body: JSON.stringify({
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
      }),
    });
    assert.equal(seedRes.status, 200);

    viteProc = spawn(
      'npm',
      ['--prefix', 'app/frontend', 'run', 'dev', '--', '--host', '127.0.0.1', '--port', String(vitePort), '--strictPort'],
      {
        env: { ...process.env, VITE_API_URL: rustUrl },
        stdio: ['ignore', 'pipe', 'pipe'],
      }
    );
    viteProc.stdout.on('data', (c) => (viteLogs += c.toString()));
    viteProc.stderr.on('data', (c) => (viteLogs += c.toString()));
    await waitForUrl(viteUrl);

    browser = await chromium.launch({
      executablePath: CHROME_PATH,
      headless: true,
      args: ['--no-sandbox', '--disable-setuid-sandbox'],
    });
    const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
    const page = await context.newPage();

    const pageErrors = [];
    const serverErrors = [];
    page.on('pageerror', (err) => pageErrors.push(err.message));
    page.on('response', (res) => {
      if (res.url().startsWith(rustUrl) && res.status() >= 500) {
        serverErrors.push(`${res.status()} ${res.url()}`);
      }
    });

    // Inject mock Tauri internals + the EXACT single-source-of-truth tauri_bridge.js
    await page.addInitScript(
      ({ baseUrl, token }) => {
        window.__tauriCalls = [];
        let maximized = false;
        let closeBehavior = 'ask';
        let adblockEnabled = true;
        window.__TAURI_INTERNALS__ = {
          invoke: async (cmd, args) => {
            window.__tauriCalls.push({ cmd, args });
            switch (cmd) {
              case 'app_get_api_config':
                return { baseUrl, token };
              case 'window_is_maximized':
                return maximized;
              case 'window_maximize':
                maximized = !maximized;
                return null;
              case 'window_minimize':
              case 'window_close':
              case 'shell_open_external':
              case 'shell_open_path':
              case 'shell_show_item':
                return null;
              case 'app_get_startup_settings':
                return { supported: false, enabled: false, reason: 'Linux dev mode' };
              case 'app_set_startup_settings':
                return { supported: false, enabled: false, reason: 'Linux dev mode' };
              case 'app_get_close_behavior':
                return closeBehavior;
              case 'app_set_close_behavior':
                closeBehavior = args?.value || 'ask';
                return closeBehavior;
              case 'adblock_get_stats':
                return { enabled: adblockEnabled, blockedCount: 42, blacklistDomains: 99, whitelistDomains: 31 };
              case 'adblock_get_log':
                return [];
              case 'adblock_toggle':
                adblockEnabled = Boolean(args?.enabled);
                return { enabled: adblockEnabled };
              case 'adblock_reset_stats':
                return { success: true };
              case 'player_open':
                return { opened: true };
              case 'player_attach':
                return { attached: true };
              case 'player_reposition':
              case 'player_detach':
                return { ok: true };
              case 'manga_save_archive':
                return { saved: true, path: '/tmp/chapter.zip', extractedPages: 2 };
              case 'manga_list_offline_chapters':
                return { chapters: [] };
              case 'manga_read_offline_chapter':
                return { pages: [], total: 0, offset: 0, hasMore: false };
              case 'manga_open_folder':
                return { path: '/tmp/MapleVault/Mangas' };
              default:
                throw new Error(`Unexpected Tauri command: ${cmd}`);
            }
          },
        };
      },
      { baseUrl: rustUrl, token: sessionToken }
    );
    await page.addInitScript({ content: bridgeJs });

    // 1. Load real React app — must authenticate via bridge's backend.getConfig() token!
    await page.goto(viteUrl, { waitUntil: 'networkidle' });
    await expect(page.getByText('Frieren').first()).toBeVisible({ timeout: 10000 });
    console.log('  [PASS] Bridge authenticated React api.ts with X-MapleVault-Token against live Rust backend');

    // 2. TitleBar detects window.electronAPI, renders native controls, and tags drag region
    await expect(page.getByTitle('Minimizar')).toBeVisible();
    await expect(page.getByTitle('Maximizar')).toBeVisible();
    await expect(page.getByTitle('Cerrar')).toBeVisible();
    const hasDragRegion = await page.evaluate(() => {
      const tb = document.querySelector('.titlebar');
      const btn = tb?.querySelector('button');
      return Boolean(tb?.hasAttribute('data-tauri-drag-region') && !btn?.hasAttribute('data-tauri-drag-region'));
    });
    assert.equal(hasDragRegion, true, '.titlebar must have data-tauri-drag-region and buttons must not');

    await page.getByTitle('Minimizar').click();
    await page.getByTitle('Maximizar').click();
    await expect.poll(async () => {
      const calls = await page.evaluate(() => window.__tauriCalls.map((c) => c.cmd));
      return calls.includes('window_minimize') && calls.includes('window_maximize') && calls.includes('window_is_maximized');
    }).toBe(true);
    console.log('  [PASS] TitleBar custom controls and data-tauri-drag-region verified');

    // 3. Settings calls startup & closeBehavior IPC commands cleanly
    await page.getByRole('button', { name: /Ajustes/i }).click();
    await expect(page.getByText('Historial de Acciones de Maple Assistant')).toBeVisible({ timeout: 10000 });
    const settingsCmds = await page.evaluate(() => window.__tauriCalls.map((c) => c.cmd));
    assert.ok(settingsCmds.includes('app_get_startup_settings'), 'Settings must invoke app_get_startup_settings');
    console.log('  [PASS] Settings interacted with Tauri startup bridge commands');

    // 4. Direct bridge contract checks (Uint8Array conversion, player, adblock, client-side S8/URL filters)
    const result = await page.evaluate(async () => {
      const stats = await window.electronAPI.adblock.getStats();
      const openRes = await window.electronAPI.player.open({ url: 'https://voe.sx/e/abc', mode: 'embedded' });
      const attachRes = await window.electronAPI.player.attach({
        url: 'https://mp4upload.com/embed-1.html',
        bounds: { x: 0, y: 0, width: 640, height: 360 },
      });
      const saveRes = await window.electronAPI.manga.saveArchive({
        series: 'Frieren',
        fileName: 'cap1.zip',
        data: new Uint8Array([80, 75, 3, 4]),
      });
      const beforeUnsafe = window.__tauriCalls.length;
      window.electronAPI.openExternal('javascript:alert(1)');
      window.electronAPI.openPath('C:\\evil.exe');
      window.electronAPI.showItemInFolder('/tmp/drop.sh');
      const afterUnsafe = window.__tauriCalls.length;

      let badInvokeRejected = false;
      try {
        await window.electronAPI.invoke('non-existent-channel');
      } catch {
        badInvokeRejected = true;
      }

      const saveCall = window.__tauriCalls.find((c) => c.cmd === 'manga_save_archive');
      return {
        stats,
        openRes,
        attachRes,
        saveRes,
        blockedClientCalls: afterUnsafe === beforeUnsafe,
        badInvokeRejected,
        isByteArray: Array.isArray(saveCall?.args?.request?.data) && saveCall.args.request.data.length === 4,
      };
    });

    assert.equal(result.stats.blockedCount, 42);
    assert.equal(result.openRes.opened, true);
    assert.equal(result.attachRes.attached, true);
    assert.equal(result.saveRes.saved, true);
    assert.equal(result.isByteArray, true, 'Uint8Array must convert to JSON number array');
    assert.equal(result.blockedClientCalls, true, 'Unsafe URL/extensions must be blocked before IPC');
    assert.equal(result.badInvokeRejected, true, 'Unknown invoke channel must reject');
    console.log('  [PASS] All bridge IPC conversions and security pre-checks verified');

    assert.equal(pageErrors.length, 0, `Page errors: ${pageErrors.join(' | ')}`);
    assert.equal(serverErrors.length, 0, `HTTP 5xx errors: ${serverErrors.join(' | ')}`);
    console.log('Phase 2 Tauri Bridge E2E OK: 0 errors');
  } catch (err) {
    console.error('Phase 2 bridge E2E failed:', err);
    if (rustLogs) console.error('--- RUST LOGS ---\n' + rustLogs);
    if (viteLogs) console.error('--- VITE LOGS ---\n' + viteLogs);
    process.exitCode = 1;
  } finally {
    if (browser) await browser.close().catch(() => {});
    await Promise.all([stopProc(viteProc), stopProc(rustProc)]);
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

main();

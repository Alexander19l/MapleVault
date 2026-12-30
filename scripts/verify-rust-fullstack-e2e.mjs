import assert from 'node:assert/strict';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { chromium, expect } from '@playwright/test';

const RUST_BIN = path.resolve('rust/target/release/maplevault-backend');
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
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'maplevault-fullstack-e2e-'));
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

    rustProc = spawn(RUST_BIN, [], {
      env: {
        ...process.env,
        PORT: String(rustPort),
        MAPLEVAULT_HOST: '127.0.0.1',
        MAPLEVAULT_API_TOKEN: '',
        DATABASE_PATH: dbPath,
        NODE_ENV: 'test',
      },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    rustProc.stdout.on('data', (c) => (rustLogs += c.toString()));
    rustProc.stderr.on('data', (c) => (rustLogs += c.toString()));
    await waitForUrl(`${rustUrl}/health`);

    // Seed 2 anime into live Rust backend
    const seeds = [
      {
        external_id: 154587,
        source: 'AniList',
        title: 'Frieren',
        synopsis: 'After a ten-year quest, an elf mage travels northward.',
        year: 2023,
        season: 'fall',
        status: 'finished',
        type: 'tv',
        episodes: 28,
        score: 9.3,
        popularity: 50000,
        studio: 'Madhouse',
        genres: ['Adventure', 'Fantasy'],
      },
      {
        external_id: 101348,
        source: 'AniList',
        title: 'Vinland Saga',
        synopsis: 'Young Thorfinn seeks revenge in the age of Vikings.',
        year: 2019,
        season: 'summer',
        status: 'finished',
        type: 'tv',
        episodes: 24,
        score: 8.8,
        popularity: 42000,
        studio: 'Wit Studio',
        genres: ['Action', 'Adventure', 'Drama'],
      },
    ];
    for (const s of seeds) {
      const res = await fetch(`${rustUrl}/anime/import`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(s),
      });
      assert.equal(res.status, 200, `Failed to seed ${s.title}`);
    }

    // Start real Vite React frontend wired directly to Rust backend
    viteProc = spawn('npm', ['--prefix', 'app/frontend', 'run', 'dev', '--', '--host', '127.0.0.1', '--port', String(vitePort), '--strictPort'], {
      env: {
        ...process.env,
        VITE_API_URL: rustUrl,
      },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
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
    page.on('dialog', (d) => d.accept());

    // 1. Dashboard loads real seeded series from Rust
    await page.goto(viteUrl, { waitUntil: 'networkidle' });
    await expect(page.getByText('Frieren').first()).toBeVisible({ timeout: 10000 });
    console.log('  [PASS] Dashboard loaded real seeded data from Rust');

    // 2. Open Maple Assistant, test help, protected confirmation gate, and persistence
    await page.getByRole('button', { name: /Abrir Maple Assistant/i }).click();
    await expect(page.getByRole('heading', { name: 'Maple Assistant' })).toBeVisible();

    const input = page.getByPlaceholder('Escribe un comando o una consulta...');
    await input.fill('ayuda');
    await input.press('Enter');
    await expect(page.getByText(/funciones principales disponibles/i)).toBeVisible({ timeout: 10000 });

    await input.fill('le doy un 9 de 10 a Frieren');
    await input.press('Enter');
    await expect(page.getByText(/Calificar Frieren con 9\/10/i)).toBeVisible({ timeout: 10000 });

    // Confirm DB NOT modified before explicit user click
    const beforeList = await (await fetch(`${rustUrl}/user-list`)).json();
    assert.equal(beforeList.length, 0, 'Score must not be written before clicking Confirmar');

    await page.getByRole('button', { name: /Confirmar/i }).click();
    await expect(page.getByText(/9\/10/).last()).toBeVisible({ timeout: 10000 });

    await expect.poll(async () => {
      const list = await (await fetch(`${rustUrl}/user-list`)).json();
      return list[0]?.user_score;
    }, { timeout: 10000 }).toBe(9);
    console.log('  [PASS] Maple Assistant confirmation gate enforced and persisted score=9');

    // Close & reopen assistant -> verify persisted history from GET /chat/history
    await page.getByRole('button', { name: 'Cerrar Maple Assistant' }).click();
    await page.getByRole('button', { name: /Abrir Maple Assistant/i }).click();
    await expect(page.getByText('le doy un 9 de 10 a Frieren').first()).toBeVisible({ timeout: 10000 });
    await page.getByRole('button', { name: 'Cerrar Maple Assistant' }).click();
    console.log('  [PASS] Maple Assistant history persisted across close/reopen');

    // 3. Settings: audited action history + startup backup + manual backup + Claude Haiku / Gemini Flash UI (no Ollama)
    await expect(page.getByText('Ollama NLP')).toHaveCount(0);
    await page.getByRole('button', { name: /Ajustes/i }).click();
    await expect(page.getByText('Asistente IA (Claude Haiku / Gemini Flash)')).toBeVisible({ timeout: 10000 });
    await expect(page.getByText(/Ollama/i)).toHaveCount(0);
    await expect(page.getByText(/Llama 3\.2/i)).toHaveCount(0);

    // Select Claude Haiku, enter API key, save -> verify saved badge & empty input (key never echoed)
    await page.locator('#ai-provider').selectOption('anthropic_haiku');
    await expect(page.locator('#ai-model')).toHaveValue('claude-haiku-4-5');
    await page.locator('#ai-api-key').fill('sk-ant-chrome-e2e-secret');
    await page.getByRole('button', { name: 'Guardar Ajustes' }).click();
    await expect(page.getByText(/Clave guardada/i)).toBeVisible({ timeout: 10000 });
    await expect(page.locator('#ai-api-key')).toHaveValue('');
    const savedAi = await (await fetch(`${rustUrl}/settings/ai`)).json();
    assert.equal(savedAi.provider, 'anthropic_haiku');
    assert.equal(savedAi.hasApiKey, true);
    assert.ok(!JSON.stringify(savedAi).includes('sk-ant-chrome-e2e-secret'));
    console.log('  [PASS] Settings dual-API UI (Haiku/Gemini), zero Ollama, secure key save verified');

    await expect(page.getByText('Historial de Acciones de Maple Assistant')).toBeVisible({ timeout: 10000 });
    await expect(page.getByText('ACTION_EXECUTION').first()).toBeVisible({ timeout: 10000 });
    await expect(page.getByText('update_score').first()).toBeVisible({ timeout: 10000 });

    const initialBackups = await (await fetch(`${rustUrl}/backup/list`)).json();
    assert.equal(initialBackups.length, 1, 'Expected 1 startup backup');
    await expect(page.getByText('Copias SQLite disponibles', { exact: true })).toBeVisible({ timeout: 10000 });
    await expect(page.getByText(initialBackups[0].name)).toBeVisible({ timeout: 10000 });

    await page.getByRole('button', { name: 'Respaldar DB SQLite' }).click();
    await expect.poll(async () => {
      const list = await (await fetch(`${rustUrl}/backup/list`)).json();
      return list.length;
    }, { timeout: 10000 }).toBe(2);
    const afterBackups = await (await fetch(`${rustUrl}/backup/list`)).json();
    await expect(page.getByText(afterBackups[0].name, { exact: true })).toBeVisible({ timeout: 10000 });
    console.log('  [PASS] Settings action history, startup backup, and manual backup verified');

    assert.equal(pageErrors.length, 0, `Uncaught page errors: ${pageErrors.join(' | ')}`);
    assert.equal(serverErrors.length, 0, `HTTP 5xx errors: ${serverErrors.join(' | ')}`);
    console.log('Full-Stack E2E OK (React Vite + Rust Backend + Headless Chrome): 0 errors');
  } catch (err) {
    console.error('Full-stack E2E failed:', err);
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

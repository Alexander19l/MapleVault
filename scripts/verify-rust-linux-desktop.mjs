#!/usr/bin/env node
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const TAURI_BIN = path.join(ROOT, 'rust/maplevault-tauri/target/release/maplevault-tauri');

function getFreePort() {
  return new Promise((resolve, reject) => {
    const srv = http.createServer();
    srv.listen(0, '127.0.0.1', () => {
      const addr = srv.address();
      srv.close(() => resolve(addr.port));
    });
    srv.on('error', reject);
  });
}

async function waitForEmbeddedBackend(url, timeoutMs = 15000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    try {
      const res = await fetch(`${url}/system/health`);
      if (res.status === 401 || res.status === 200) return res.status;
    } catch {
      // retry
    }
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error(`Timed out waiting for embedded backend inside maplevault-tauri at ${url}`);
}

async function main() {
  if (!fs.existsSync(TAURI_BIN)) {
    throw new Error(`Missing native Linux Tauri binary: ${TAURI_BIN}`);
  }

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'mv-linux-tauri-'));
  const port = await getFreePort();
  const baseUrl = `http://127.0.0.1:${port}`;
  let stderr = '';
  let stdout = '';

  const proc = spawn(TAURI_BIN, [], {
    env: {
      ...process.env,
      MAPLEVAULT_DATA_DIR: tmpDir,
      MAPLEVAULT_PORT: String(port),
      NODE_ENV: 'test',
      MAPLEVAULT_DISABLE_OS_KEYRING: '1',
      // Avoid DMA-BUF rendering issues in automated headless/Wayland checks if unset
      WEBKIT_DISABLE_DMABUF_RENDERER: process.env.WEBKIT_DISABLE_DMABUF_RENDERER ?? '1',
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });

  proc.stdout.on('data', (d) => { stdout += d.toString(); });
  proc.stderr.on('data', (d) => { stderr += d.toString(); });

  const checks = [];
  async function check(name, fn) {
    await fn();
    checks.push({ name, ok: true });
  }

  try {
    const statusWithoutToken = await waitForEmbeddedBackend(baseUrl);

    await check('Native Linux Tauri binary stays alive & boots embedded Axum backend', async () => {
      assert.equal(proc.exitCode, null, `maplevault-tauri exited early: ${stderr}`);
      assert.ok(
        stderr.includes(`[MapleVault Desktop] Backend embebido listo en ${baseUrl}`),
        `Expected startup log on stderr, got: ${stderr}`
      );
      assert.equal(statusWithoutToken, 401, 'Embedded backend must reject requests without X-MapleVault-Token');
    });

    await check('Tauri CORS allows tauri://localhost & http://tauri.localhost and blocks untrusted origins', async () => {
      const okLinux = await fetch(`${baseUrl}/system/health`, {
        method: 'OPTIONS',
        headers: {
          Origin: 'tauri://localhost',
          'Access-Control-Request-Method': 'GET',
        },
      });
      assert.ok(okLinux.status === 200 || okLinux.status === 204, `Expected 200/204 for tauri://localhost, got ${okLinux.status}`);
      assert.equal(okLinux.headers.get('access-control-allow-origin'), 'tauri://localhost');

      const okWin = await fetch(`${baseUrl}/system/health`, {
        method: 'OPTIONS',
        headers: {
          Origin: 'http://tauri.localhost',
          'Access-Control-Request-Method': 'GET',
        },
      });
      assert.ok(okWin.status === 200 || okWin.status === 204, `Expected 200/204 for http://tauri.localhost, got ${okWin.status}`);
      assert.equal(okWin.headers.get('access-control-allow-origin'), 'http://tauri.localhost');

      const blocked = await fetch(`${baseUrl}/system/health`, {
        method: 'OPTIONS',
        headers: {
          Origin: 'https://evil.example',
          'Access-Control-Request-Method': 'GET',
        },
      });
      assert.equal(blocked.status, 403, `Expected 403 for untrusted origin, got ${blocked.status}`);
    });

    await check('Creates SQLite DB and automatic startup backup inside MAPLEVAULT_DATA_DIR', async () => {
      assert.ok(fs.existsSync(path.join(tmpDir, 'database.sqlite')), 'database.sqlite missing');
      const backupDir = path.join(tmpDir, 'backups');
      assert.ok(fs.existsSync(backupDir), 'backups directory missing');
      const backups = fs.readdirSync(backupDir).filter((f) => f.endsWith('.sqlite'));
      assert.ok(backups.length >= 1, 'Expected at least 1 startup backup');
    });

    await check('Clean SIGTERM shutdown with no orphan backend', async () => {
      proc.kill('SIGTERM');
      const exitCode = await new Promise((resolve) => {
        const timer = setTimeout(() => {
          try { proc.kill('SIGKILL'); } catch {}
          resolve('timeout');
        }, 6000);
        proc.once('exit', (code) => {
          clearTimeout(timer);
          resolve(code);
        });
      });
      assert.notEqual(exitCode, 'timeout', 'Process did not shut down cleanly on SIGTERM');

      // Backend port should stop accepting connections
      let stillUp = false;
      try {
        await fetch(`${baseUrl}/system/health`);
        stillUp = true;
      } catch {
        stillUp = false;
      }
      assert.equal(stillUp, false, 'Embedded backend should be stopped after shutdown');
    });

    console.log(JSON.stringify({ passed: checks.length, checks }, null, 2));
  } catch (err) {
    console.error('Linux Tauri verification failed:', err);
    if (stderr.trim()) console.error('--- STDERR ---\n' + stderr);
    if (stdout.trim()) console.error('--- STDOUT ---\n' + stdout);
    process.exitCode = 1;
  } finally {
    if (proc.exitCode === null) {
      try { proc.kill('SIGKILL'); } catch {}
    }
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

main();

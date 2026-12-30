#!/usr/bin/env node
/**
 * Live embed & zero-popup verification using /usr/bin/google-chrome + CDP.
 * Picks real embed URLs from /tmp/mv-anime-sources-report.json (AnimeAV1, TioAnime, JKAnime, LatAnime),
 * injects MapleVault's ADBLOCK_CSS + ADBLOCK_JS into every frame via Page.addScriptToEvaluateOnNewDocument,
 * denies popups / monitors Target.targetCreated, and verifies 0 popups opened & frame loaded cleanly.
 */
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '..');

// Extract exact ADBLOCK_CSS and ADBLOCK_JS from rust/maplevault-player-poc/src/adblock_engine.rs
const adblockSrc = fs.readFileSync(
  path.join(repoRoot, 'rust/maplevault-player-poc/src/adblock_engine.rs'),
  'utf8'
);
const cssMatch = adblockSrc.match(/pub const ADBLOCK_CSS: &str = r#"([\s\S]*?)"#;/);
const jsMatch = adblockSrc.match(/pub const ADBLOCK_JS: &str = r#"([\s\S]*?)"#;/);
if (!cssMatch || !jsMatch) {
  throw new Error('Could not extract ADBLOCK_CSS / ADBLOCK_JS from adblock_engine.rs');
}
const injectionScript = `
  (function() {
    try {
      const s = document.createElement('style');
      s.textContent = ${JSON.stringify(cssMatch[1])};
      (document.head || document.documentElement).appendChild(s);
    } catch (_) {}
  })();
  ${jsMatch[1]}
`;

const reportPath = fs.existsSync('/tmp/mv-multiyear-report.json')
  ? '/tmp/mv-multiyear-report.json'
  : '/tmp/mv-anime-sources-report.json';
const report = JSON.parse(fs.readFileSync(reportPath, 'utf8'));
const targets = [];
for (const provId of ['animeav1', 'monoschinos', 'tioanime', 'jkanime', 'latanime', 'animeflv']) {
  const embeds = report.providerStats?.[provId]?.sampleEmbeds || [];
  if (embeds.length > 0) {
    targets.push({ provider: provId, ...embeds[0] });
  }
}

if (targets.length === 0) {
  throw new Error('No sample embeds found in /tmp/mv-anime-sources-report.json');
}

const debugPort = 9300 + Math.floor(Math.random() * 400);
const userDataDir = '/tmp/mv-chrome-adblock-check';
fs.rmSync(userDataDir, { recursive: true, force: true });
fs.mkdirSync(userDataDir, { recursive: true });

class CdpClient {
  constructor(wsUrl) {
    this.ws = new WebSocket(wsUrl);
    this.nextId = 1;
    this.pending = new Map();
    this.listeners = new Map();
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
      } else if (msg.method) {
        const fns = this.listeners.get(msg.method) || [];
        for (const fn of fns) fn(msg.params, msg.sessionId);
      }
    });
  }
  on(method, fn) {
    if (!this.listeners.has(method)) this.listeners.set(method, []);
    this.listeners.get(method).push(fn);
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
  close() {
    try { this.ws.close(); } catch {}
  }
}

async function waitForDevTools() {
  for (let i = 0; i < 40; i++) {
    try {
      const res = await fetch(`http://127.0.0.1:${debugPort}/json/version`);
      if (res.ok) return await res.json();
    } catch {}
    await new Promise(r => setTimeout(r, 200));
  }
  throw new Error('Chrome CDP did not start');
}

async function main() {
  const chrome = spawn('/usr/bin/google-chrome', [
    '--headless=new',
    '--no-sandbox',
    '--disable-gpu',
    '--disable-dev-shm-usage',
    `--remote-debugging-port=${debugPort}`,
    `--user-data-dir=${userDataDir}`,
    'about:blank',
  ], { stdio: ['ignore', 'ignore', 'ignore'] });

  let browserCdp;
  const results = [];
  try {
    const version = await waitForDevTools();
    browserCdp = new CdpClient(version.webSocketDebuggerUrl);
    await browserCdp.connect();

    for (const item of targets) {
      let popupsOpened = 0;
      const blockedLogs = [];
      const createdTarget = await browserCdp.send('Target.createTarget', { url: 'about:blank' });
      const { targetId } = createdTarget;

      const onTargetCreated = (params) => {
        if (params?.targetInfo?.type === 'page' && params.targetInfo.openerId === targetId) {
          popupsOpened++;
          void browserCdp.send('Target.closeTarget', { targetId: params.targetInfo.targetId }).catch(() => {});
        }
      };
      browserCdp.on('Target.targetCreated', onTargetCreated);
      await browserCdp.send('Target.setDiscoverTargets', { discover: true });

      const { sessionId } = await browserCdp.send('Target.attachToTarget', { targetId, flatten: true });
      await browserCdp.send('Page.enable', {}, sessionId);
      await browserCdp.send('Runtime.enable', {}, sessionId);
      await browserCdp.send('Page.addScriptToEvaluateOnNewDocument', { source: injectionScript }, sessionId);

      // Mirror the full native WebKitUserContentFilter ad/tracker network blocklist
      await browserCdp.send('Fetch.enable', {
        patterns: [
          { urlPattern: '*doubleclick*' },
          { urlPattern: '*googlesyndication*' },
          { urlPattern: '*googleadservices*' },
          { urlPattern: '*imasdk.googleapis.com*' },
          { urlPattern: '*connatix*' },
          { urlPattern: '*feafree*' },
          { urlPattern: '*ad.turn.com*' },
          { urlPattern: '*ads-twitter*' },
          { urlPattern: '*cleargreenvest*' },
          { urlPattern: '*yfdpco8*' },
          { urlPattern: '*mc.yandex.ru*' },
          { urlPattern: '*top-fwz1.mail.ru*' },
          { urlPattern: '*outbrain*' },
          { urlPattern: '*pubfuture*' },
          { urlPattern: '*vdo.ai*' },
          { urlPattern: '*anyclip*' },
          { urlPattern: '*jwpltx*' },
          { urlPattern: '*2mdn.net*' },
          { urlPattern: '*fundingchoicesmessages*' },
          { urlPattern: '*adsco.re*' },
          { urlPattern: '*popads*' },
          { urlPattern: '*popcash*' },
          { urlPattern: '*adsterra*' },
          { urlPattern: '*exoclick*' },
          { urlPattern: '*propellerads*' },
          { urlPattern: '*monetag*' },
          { urlPattern: '*acscdn*' },
        ],
      }, sessionId);
      browserCdp.on('Fetch.requestPaused', (params, sid) => {
        if (sid === sessionId) {
          blockedLogs.push(params.request.url);
          void browserCdp.send('Fetch.failRequest', { requestId: params.requestId, errorReason: 'BlockedByClient' }, sessionId).catch(() => {});
        }
      });

      const consoleBlocked = [];
      browserCdp.on('Runtime.consoleAPICalled', (params, sid) => {
        if (sid === sessionId) {
          const text = (params.args || []).map(a => a.value ?? a.description ?? '').join(' ');
          if (text.includes('MapleVault AdBlock')) consoleBlocked.push(text);
        }
      });

      await browserCdp.send('Page.navigate', { url: item.url }, sessionId);
      await new Promise(r => setTimeout(r, 4500));

      // Attempt synthetic window.open and click on a _blank ad link to prove JS guard holds
      const guardTest = await browserCdp.send('Runtime.evaluate', {
        expression: `(() => {
          const win = window.open('https://popads.net/evil-popup', '_blank');
          return {
            openBlocked: win === null,
            hasVideoOrIframe: Boolean(document.querySelector('video, iframe')),
            readyState: document.readyState,
            bodyLen: (document.body?.innerHTML || '').length,
            title: document.title || ''
          };
        })()`,
        returnByValue: true,
      }, sessionId);

      const info = guardTest?.result?.value || {};
      results.push({
        provider: item.provider,
        anime: item.anime,
        server: item.server,
        url: item.url,
        playbackMode: item.playbackMode,
        popupsOpened,
        adRequestsBlocked: blockedLogs.length,
        consoleBlocks: consoleBlocked.length,
        openBlocked: info.openBlocked === true,
        hasVideoOrIframe: Boolean(info.hasVideoOrIframe),
        readyState: info.readyState,
        bodyLen: info.bodyLen,
        title: info.title,
      });

      console.log(
        `[${popupsOpened === 0 && info.openBlocked ? 'PASS' : 'FAIL'}] ${item.provider} (${item.server}) "${item.anime}" => ` +
        `popups=${popupsOpened}, openBlocked=${info.openBlocked}, adReqBlocked=${blockedLogs.length}, media=${info.hasVideoOrIframe}, body=${info.bodyLen}B`
      );

      await browserCdp.send('Target.closeTarget', { targetId });
    }

    fs.writeFileSync('/tmp/mv-embed-adblock-report.json', JSON.stringify({ timestamp: new Date().toISOString(), results }, null, 2));
    const allZeroPopups = results.every(r => r.popupsOpened === 0 && r.openBlocked);
    console.log(`\nEmbed adblock/popup verification: ${allZeroPopups ? 'PASS (0 popups across all embeds)' : 'FAIL'}`);
    if (!allZeroPopups) process.exitCode = 1;
  } finally {
    if (browserCdp) browserCdp.close();
    chrome.kill('SIGTERM');
  }
}

main().catch(err => {
  console.error(err);
  process.exit(1);
});

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2501: real-Chrome verification that trusted pointer/key events inside an opaque
// srcdoc App iframe reach mountAppView's onUserActivity callback, while synthetic
// untrusted DOM events inside the App are ignored.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { packView } from '../pack.mjs';
import { clientViewChromiumArgs } from '../chromium-launch.mjs';
import { buildHostHtml } from './host-document.mjs';

const pkgRoot = fileURLToPath(new URL('..', import.meta.url));

function findChrome() {
  const candidates = [
    process.env.CHARIOX_TEST_CHROME,
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
    '/opt/google/chrome/chrome',
    '/usr/bin/google-chrome',
    '/usr/bin/chromium',
    '/usr/bin/chromium-browser',
  ].filter(Boolean);
  for (const path of candidates) {
    if (existsSync(path)) return path;
  }
  return null;
}

async function connectCdp(port) {
  let target = null;
  for (let i = 0; i < 60; i += 1) {
    try {
      const res = await fetch(`http://127.0.0.1:${port}/json/list`);
      const list = await res.json();
      target = list.find(item => item.type === 'page' && item.webSocketDebuggerUrl);
      if (target) break;
    } catch {}
    await new Promise(r => setTimeout(r, 100));
  }
  if (!target) throw new Error('Timed out waiting for Chrome DevTools target');
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    ws.addEventListener('open', resolve, { once: true });
    ws.addEventListener('error', reject, { once: true });
  });
  let seq = 1;
  const pending = new Map();
  ws.addEventListener('message', event => {
    const msg = JSON.parse(String(event.data));
    if (msg.id && pending.has(msg.id)) {
      const { resolve, reject } = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) reject(new Error(msg.error.message || JSON.stringify(msg.error)));
      else resolve(msg.result);
    }
  });
  const send = (method, params = {}) => new Promise((resolve, reject) => {
    const id = seq++;
    pending.set(id, { resolve, reject });
    ws.send(JSON.stringify({ id, method, params }));
  });
  const evalJs = async expression => {
    const res = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
    if (res.exceptionDetails) throw new Error(res.exceptionDetails.text || JSON.stringify(res.exceptionDetails));
    return res.result?.value;
  };
  return { ws, send, evalJs };
}

test('real Chrome opaque App iframe reports trusted pointer and key activity to onUserActivity and ignores synthetic events', async t => {
  const chromePath = findChrome();
  if (!chromePath) {
    t.skip('No Chrome/Chromium binary available on this host');
    return;
  }

  const hostHtml = await buildHostHtml();
  const hostPolicy = /<meta http-equiv="Content-Security-Policy" content="([^"]+)">/.exec(hostHtml)?.[1];
  const clientSrc = await readFile(join(pkgRoot, 'client.mjs'), 'utf8');
  const bridgeSrc = await readFile(join(pkgRoot, 'call-bridge.mjs'), 'utf8');

  const keyPair = await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']);
  const manifest = {
    schema: 'chariox.app.v2',
    appContractVersion: 3,
    publisher: { id: 'com.chariox.test', keyId: 'k1' },
    ui: { entry: 'ui/index.html', windowMode: 'single' },
  };
  const guestScript = `
const root = document.getElementById('app') || document.body;
const btn = document.createElement('button');
btn.id = 'tap';
btn.textContent = 'Tap inside App';
btn.style.cssText = 'position:fixed;inset:0;width:100%;height:100%;font-size:24px;';
root.append(btn);
document.dispatchEvent(new Event('pointerdown', { bubbles: true }));
document.dispatchEvent(new KeyboardEvent('keydown', { key: 'x', bubbles: true }));
await window.chariox.call('ready', { origin: window.origin });
`;
  const packed = await packView(
    manifest,
    { schema: 'chariox.app-view-source.v1', rootId: 'app', script: guestScript, style: 'html,body{margin:0;width:100%;height:100%}' },
    keyPair,
  );

  const harnessHtml = `<!doctype html>
<html><head><meta charset="utf-8"><style>html,body{margin:0;width:100%;height:100%}#mount{width:300px;height:200px}</style></head>
<body><div id="mount"></div><script type="module">
import { mountAppView } from '/assets/app-view-host/client.mjs';
window.__activityCount = 0;
window.__guestReady = false;
window.__view = mountAppView(document.getElementById('mount'), {
  hostUrl: '/assets/app-view-host/host.html',
  bundle: ${JSON.stringify(packed.bundle)},
  trust: ${JSON.stringify(packed.trust)},
  call: async method => {
    if (method === 'ready') window.__guestReady = true;
    return { ok: true };
  },
  onUserActivity: () => {
    window.__activityCount += 1;
  },
});
await window.__view.ready;
</script></body></html>`;

  const server = createServer((req, res) => {
    const path = new URL(req.url, 'http://127.0.0.1').pathname;
    if (path === '/harness.html') {
      res.writeHead(200, { 'Content-Type': 'text/html' });
      res.end(harnessHtml);
      return;
    }
    if (path === '/assets/app-view-host/host.html') {
      res.writeHead(200, {
        'Content-Type': 'text/html',
        'Content-Security-Policy': `${hostPolicy}; frame-ancestors 'self'`,
      });
      res.end(hostHtml);
      return;
    }
    if (path === '/assets/app-view-host/client.mjs') {
      res.writeHead(200, { 'Content-Type': 'text/javascript' });
      res.end(clientSrc);
      return;
    }
    if (path === '/assets/app-view-host/call-bridge.mjs') {
      res.writeHead(200, { 'Content-Type': 'text/javascript' });
      res.end(bridgeSrc);
      return;
    }
    res.writeHead(404);
    res.end();
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  t.after(() => new Promise(resolve => { server.closeAllConnections?.(); server.close(resolve); }));
  const harnessUrl = `http://127.0.0.1:${server.address().port}/harness.html`;

  const profileDir = await mkdtemp(join(tmpdir(), 'chariox-av-activity-'));
  const debugPort = 20000 + Math.floor(Math.random() * 20000);
  const chrome = spawn(chromePath, [
    '--headless=new',
    `--user-data-dir=${profileDir}`,
    `--remote-debugging-port=${debugPort}`,
    '--disable-gpu',
    ...(process.getuid?.() === 0 ? ['--no-sandbox', '--disable-dev-shm-usage'] : []),
    ...clientViewChromiumArgs,
    harnessUrl,
  ], { stdio: ['ignore', 'ignore', 'pipe'] });

  t.after(async () => {
    if (chrome.exitCode === null) {
      chrome.kill('SIGTERM');
      await new Promise(resolve => {
        const timer = setTimeout(() => { if (chrome.exitCode === null) chrome.kill('SIGKILL'); resolve(); }, 2000);
        chrome.once('exit', () => { clearTimeout(timer); resolve(); });
      });
    }
    await rm(profileDir, { recursive: true, force: true }).catch(() => {});
  });

  const cdp = await connectCdp(debugPort);
  t.after(() => { try { cdp.ws.close(); } catch {} });

  // Wait for the opaque App iframe to mount and run its synthetic events.
  for (let i = 0; i < 50; i += 1) {
    if (await cdp.evalJs('Boolean(window.__guestReady)')) break;
    await new Promise(r => setTimeout(r, 100));
  }
  assert.equal(await cdp.evalJs('Boolean(window.__guestReady)'), true, 'opaque guest app must mount');
  await new Promise(r => setTimeout(r, 150));
  assert.equal(await cdp.evalJs('window.__activityCount'), 0, 'untrusted synthetic DOM events must not fire onUserActivity');

  // Real trusted mouse click inside the opaque App iframe must fire onUserActivity.
  await cdp.send('Input.dispatchMouseEvent', { type: 'mousePressed', x: 150, y: 100, button: 'left', clickCount: 1 });
  await cdp.send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: 150, y: 100, button: 'left', clickCount: 1 });
  for (let i = 0; i < 20; i += 1) {
    if (await cdp.evalJs('window.__activityCount >= 1')) break;
    await new Promise(r => setTimeout(r, 50));
  }
  assert.equal(await cdp.evalJs('window.__activityCount'), 1, 'real pointer click inside opaque App iframe must fire onUserActivity');

  // Wait past the 100ms throttle, then send a real keypress while ALREADY focused inside the opaque App iframe.
  await new Promise(r => setTimeout(r, 160));
  await cdp.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'a', code: 'KeyA', text: 'a' });
  await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'a', code: 'KeyA' });
  for (let i = 0; i < 20; i += 1) {
    if (await cdp.evalJs('window.__activityCount >= 2')) break;
    await new Promise(r => setTimeout(r, 50));
  }
  assert.equal(await cdp.evalJs('window.__activityCount'), 2, 'real keydown inside already-focused opaque App iframe must fire onUserActivity');
});

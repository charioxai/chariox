// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 532: on high-DPI pages, clipped/dense CDP screenshots temporarily paint the clipped
// region at (0, 0) of Chrome's headed X11 window. Native capture must retire active leases
// and stay fenced until Viz finishes restoring the frame (including scrolled DPR 2 clips).
import test from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, rm } from 'node:fs/promises';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { KernelBrowserHost } from './kernel-browser-host.mjs';
import { HostChromium } from './kernel-browser-process.mjs';
import { LinuxCapture } from './kernel-browser-native.mjs';

assert(process.env.CHARIOX_MDACCESS_DRILL_ROOT, 'explicit disposable root required');

const PAGE = `<!doctype html>
<html>
<head>
<meta charset="utf-8">
<style>
  html, body { margin: 0; padding: 0; width: 900px; height: 2600px; background: #101010; overflow-x: hidden; }
  #region-a { position: absolute; left: 0; top: 0; width: 380px; height: 240px; background: #ff0000; }
  #region-b { position: absolute; left: 520px; top: 340px; width: 300px; height: 200px; background: #00ff00; }
  #region-c { position: absolute; left: 0; top: 1000px; width: 380px; height: 240px; background: #0000ff; }
  #region-d { position: absolute; left: 520px; top: 1340px; width: 300px; height: 200px; background: #ff00ff; }
  #ticker { position: absolute; left: 420px; top: 20px; width: 60px; height: 60px; background: #333; }
</style>
</head>
<body>
  <div id="region-a"></div>
  <div id="region-b"></div>
  <div id="region-c"></div>
  <div id="region-d"></div>
  <div id="ticker"></div>
  <script>
    let n = 0;
    const el = document.getElementById('ticker');
    function tick() {
      n = (n + 1) % 256;
      el.style.background = 'rgb(' + n + ', 40, 40)';
      requestAnimationFrame(tick);
    }
    requestAnimationFrame(tick);
  </script>
</body>
</html>`;

// Sample BGR0 pixels inside the top-left watched region (device pixels, avoiding edges).
function sampleTopLeftRgb(raw, scale) {
  const w = raw.width, h = raw.height, px = raw.pixels;
  if (!px || w < 100 * scale || h < 100 * scale) return null;
  let total = 0, rSum = 0, gSum = 0, bSum = 0, wrong = 0;
  for (let gy = 0; gy < 10; gy++) {
    const y = (30 + gy * 18) * scale;
    for (let gx = 0; gx < 10; gx++) {
      const x = (30 + gx * 30) * scale;
      const off = (y * w + x) * 4;
      const b = px[off], g = px[off + 1], r = px[off + 2];
      rSum += r; gSum += g; bSum += b; total++;
      // Green (region-b), magenta (region-d), or bright white (Chrome X11 clip surround) = leak.
      if ((g > 180 && r < 80) || (r > 180 && g > 180 && b > 180) || (r > 180 && b > 180 && g < 80)) wrong++;
    }
  }
  return { total, wrong, r: Math.round(rSum / total), g: Math.round(gSum / total), b: Math.round(bSum / total) };
}

async function withHeadedChrome(run) {
  const base = process.env.CHARIOX_MDACCESS_DRILL_ROOT;
  const root = await mkdtemp(path.join(base, 'row532-')), apps = await mkdtemp(path.join(base, 'row532-apps-'));
  const server = createServer((req, res) => { res.setHeader('Content-Type', 'text/html'); res.end(PAGE); });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const origin = `http://127.0.0.1:${server.address().port}`;
  const environment = {
    ...process.env,
    CHARIOX_KERNEL_BROWSER_DISPLAY: '1',
    CHARIOX_KERNEL_BROWSER_MIRROR: '1',
    CHARIOX_KERNEL_BROWSER_HEADLESS: '0',
  };
  delete environment.DISPLAY;
  delete environment.XAUTHORITY;
  const chromium = new HostChromium(root, { appStorageRoot: apps, environment });
  const host = new KernelBrowserHost(root, { appStorageRoot: apps, chromium });
  try {
    await run({ host, chromium, origin });
  } finally {
    await host.stop();
    if (chromium.browserUser) await rm(chromium.browserUser.root, { recursive: true, force: true });
    server.closeAllConnections?.();
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true });
    await rm(apps, { recursive: true, force: true });
  }
}

test('row 532: DPR 2 clipped tile, viewer-density scale=2, and scrolled screenshots leak 0 wrong-region frames', () => withHeadedChrome(async ({ host, chromium, origin }) => {
  const tab = await host.request({ op: 'open', url: `${origin}/` });
  assert.ok(chromium.connection?.presentationFence, 'presentationFence required on headed desktop');
  let stored = host.tabs.get(tab.tab_id);
  let { connection, sessionId } = await host.browser.resolvePageTarget(stored.target_id);
  for (let i = 0; i < 100; i++) {
    const ready = await connection.send('Runtime.evaluate', { expression: "document.readyState === 'complete' && location.protocol === 'http:'", returnByValue: true }, sessionId).catch(() => null);
    if (ready?.result?.value === true) break;
    await delay(25);
  }
  stored = await host.displayTarget({ tab_id: tab.tab_id, generation: host.generation });
  ({ connection, sessionId } = await host.browser.resolvePageTarget(stored.target_id));
  const currentFrame = host.browser.currentPageFrame(stored.target_id);
  if (currentFrame?.frame?.loaderId) stored = { ...stored, document_id: currentFrame.frame.loaderId };
  const size = { width: 1280, height: 800 };
  const hostScale = chromium.scale ?? 1;
  const scale = 1;

  let expectedColor = 'red';
  let published = 0;
  const leaks = [];
  const capture = new LinuxCapture({
    size,
    display: chromium.display,
    pid: chromium.browserPid,
    connection,
    sessionId,
    tab: stored,
    scale,
    hostScale,
    policy: host.protection,
    browser: host.browser,
    frames: frameId => host.browser.frameSession?.(frameId, connection),
    screenshot: async () => ({ data_base64: (await connection.send('Page.captureScreenshot', { format: 'png' }, sessionId)).data }),
    allowed: () => true,
  });

  const off = capture.subscribe(frame => {
    if (!expectedColor) return;
    const sample = sampleTopLeftRgb(frame.raw, scale);
    if (!sample) return;
    published++;
    const matchesExpected = expectedColor === 'red'
      ? (sample.r > 200 && sample.g < 40 && sample.b < 40)
      : (sample.b > 200 && sample.r < 40 && sample.g < 40);
    if (sample.wrong > 0 || !matchesExpected) {
      leaks.push({ expectedColor, published, ...sample });
    }
  });

  const wakeTimer = setInterval(() => { if (!capture.closed) capture.wake(true); }, 8);
  try {
    await capture.start();
    // Direct CDP screenshots leave the tab unwatched. Keep the viewer present
    // through all three phases so the host does not put its renderer to sleep.
    const { subscription_id } = await host.request({
      op: 'mirror_subscribe', tab_id: tab.tab_id, generation: host.generation, device_scale_factor: 1, wire: 2,
    });
    await host.request({
      op: 'mirror_next', subscription_id, generation: host.generation, after_sequence: 0, drift_nodes: [], wait_ms: 0,
    });
    assert.ok(host.isTabWatched(tab.tab_id));
    // Switch page to DPR 2 (as Room Browser does on DPR 2 viewers while headed window stays 1280x800).
    await connection.send('Emulation.setDeviceMetricsOverride', { width: size.width, height: size.height, deviceScaleFactor: 2, mobile: false }, sessionId);
    const dpr = (await connection.send('Runtime.evaluate', { expression: 'window.devicePixelRatio', returnByValue: true }, sessionId)).result.value;
    assert.equal(dpr, 2, 'page runs at DPR 2');
    for (let i = 0; i < 60 && published === 0; i++) await delay(25);
    assert.ok(published > 0, 'native capture published initial DPR 2 frame');

    // Phase 1: unscrolled DPR 2 clipped tile screenshots (scale=1) of bottom-right green region.
    for (let i = 0; i < 10; i++) {
      await connection.send('Page.captureScreenshot', { format: 'png', clip: { x: 520, y: 340, width: 300, height: 200, scale: 1 } }, sessionId);
      await delay(20);
    }

    // Phase 2: unscrolled DPR 2 viewer-density screenshots (scale=2) of bottom-right green region.
    for (let i = 0; i < 10; i++) {
      await connection.send('Page.captureScreenshot', { format: 'png', clip: { x: 520, y: 340, width: 300, height: 200, scale: 2 } }, sessionId);
      await delay(20);
    }

    // Phase 3: scroll to y=1000 (top-left is now blue #0000ff), take clipped screenshots of scrolled magenta region.
    expectedColor = null;
    await connection.send('Runtime.evaluate', { expression: 'window.scrollTo(0, 1000); new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))', awaitPromise: true }, sessionId);
    await delay(150);
    expectedColor = 'blue';
    const beforeScrollShots = published;
    for (let i = 0; i < 10; i++) {
      await connection.send('Page.captureScreenshot', { format: 'png', clip: { x: 520, y: 1340, width: 300, height: 200, scale: 1 } }, sessionId);
      await delay(20);
    }
    assert.ok(published > beforeScrollShots, 'native capture kept publishing during scrolled DPR 2 phase');
    assert.deepEqual(leaks, [], `wrong-region or transient pixels leaked past presentationFence (${leaks.length}/${published} frames): ${JSON.stringify(leaks.slice(0, 5))}`);
  } finally {
    clearInterval(wakeTimer);
    off();
    await capture.close();
  }
}));

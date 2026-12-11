// Row 665: real headed Chromium 155 on Xvfb — simultaneous region video across foreground and
// background Tabs plus unthrottled background rendering for watched Tabs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { KernelBrowserHost } from './kernel-browser-host.mjs';
import { HostChromium } from './kernel-browser-process.mjs';

const VIDEO_PAGE = (label, colorA, colorB) => `<!doctype html>
<html><head><meta charset="utf-8"><title>${label}</title></head>
<body style="margin:0;background:#111">
<video id="v" autoplay muted playsinline width="320" height="180" style="display:block;margin:16px;width:320px;height:180px"></video>
<canvas id="src" width="320" height="180" style="display:none"></canvas>
<script>
const c = document.getElementById('src'), ctx = c.getContext('2d');
window.__raf = 0; window.__timer = 0;
setInterval(() => { window.__timer++; }, 50);
function draw() {
  window.__raf++;
  ctx.fillStyle = (window.__raf % 2) ? '${colorA}' : '${colorB}';
  ctx.fillRect(0, 0, 320, 180);
  ctx.fillStyle = '#ffffff';
  ctx.fillRect((window.__raf * 11) % 280, 60, 40, 60);
  requestAnimationFrame(draw);
}
draw();
const v = document.getElementById('v');
v.srcObject = c.captureStream(30);
v.play().catch(() => {});
</script></body></html>`;

async function waitForRegionSlot(host, subscriptionId, scope) {
  let after = 0;
  for (let attempt = 0; attempt < 40; attempt++) {
    const packet = await host.request({ op: 'mirror_next', subscription_id: subscriptionId, generation: host.generation, after_sequence: after, drift_nodes: [], wait_ms: 200, observed_by: scope });
    if (packet.sequence > after) after = packet.sequence;
    const stream = host.mirror.streams.get(subscriptionId);
    const tile = [...(stream?.regionRecords ?? [])].find(([, r]) => r.kind === 'tile');
    if (tile) return { document_id: stream.document_id, sequence: packet.sequence, region_id: tile[0] };
    await delay(100);
  }
  throw new Error('video tile region never appeared in mirror2 packets');
}

async function collectFrames(host, subscriptionId, scope, count = 3) {
  let after = 0, received = 0;
  const deadline = Date.now() + 15_000;
  while (received < count && Date.now() < deadline) {
    const res = await host.request({
      op: 'screenshot',
      display_subscription_id: subscriptionId,
      generation: host.generation,
      after_sequence: after,
      observed_by: scope,
    });
    if (res.frame_sent && res.display_frame) {
      received++;
      after = res.display_frame.sequence;
    } else {
      await delay(30);
    }
  }
  return received;
}

test('row 665: headed browser streams live region video from active and background tabs simultaneously without throttling', { timeout: 120_000 }, async () => {
  assert(process.env.CHARIOX_KERNEL_BROWSER_EXECUTABLE, 'explicit installed Chromium required');
  const root = await mkdtemp(path.join(tmpdir(), 'row665-simultaneous-'));
  const apps = path.join(root, 'apps');
  const server = createServer((req, res) => {
    res.setHeader('Content-Type', 'text/html; charset=utf-8');
    res.end(req.url === '/b' ? VIDEO_PAGE('Tab B', '#2060f0', '#f0d020') : VIDEO_PAGE('Tab A', '#e02020', '#20c020'));
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const origin = `http://127.0.0.1:${server.address().port}`;
  const environment = {
    ...process.env,
    CHARIOX_KERNEL_BROWSER_DISPLAY: '1',
    CHARIOX_KERNEL_BROWSER_MIRROR: '1',
  };
  const host = new KernelBrowserHost(root, { appStorageRoot: apps, chromium: new HostChromium(root, { appStorageRoot: apps, environment }) });
  const evalTab = async (tabId, expression) => {
    const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(tabId).target_id);
    return (await connection.send('Runtime.evaluate', { expression, returnByValue: true }, sessionId)).result.value;
  };
  try {
    const openA = await host.request({ op: 'open', url: `${origin}/a` });
    const openB = await host.request({ op: 'open', url: `${origin}/b` });
    await delay(600);
    // Tab B is active (opened second); Tab A is in the background.
    assert.equal(await host.nativeFront(host.tabs.get(openB.tab_id)), true, 'Tab B is foreground');
    assert.equal(await host.nativeFront(host.tabs.get(openA.tab_id)), false, 'Tab A is background');

    const scopeA = 'terminal:pane-a', scopeB = 'terminal:pane-b';
    const mirrorA = await host.request({ op: 'mirror_subscribe', tab_id: openA.tab_id, generation: host.generation, device_scale_factor: 1, wire: 2, observed_by: scopeA });
    const mirrorB = await host.request({ op: 'mirror_subscribe', tab_id: openB.tab_id, generation: host.generation, device_scale_factor: 1, wire: 2, observed_by: scopeB });
    const [slotA, slotB] = await Promise.all([
      waitForRegionSlot(host, mirrorA.subscription_id, scopeA),
      waitForRegionSlot(host, mirrorB.subscription_id, scopeB),
    ]);

    // Subscribe BOTH Tab B (foreground native) and Tab A (background screencast) simultaneously!
    const regB = await host.request({
      op: 'display_subscribe', tab_id: openB.tab_id, generation: host.generation, observed_by: scopeB,
      codecs: ['png', 'avc1.420033'], bitrate: 2_000_000, device_scale_factor: 1,
      target: { kind: 'region', mirror_subscription_id: mirrorB.subscription_id, ...slotB },
    });
    const regA = await host.request({
      op: 'display_subscribe', tab_id: openA.tab_id, generation: host.generation, observed_by: scopeA,
      codecs: ['png', 'avc1.420033'], bitrate: 2_000_000, device_scale_factor: 1,
      target: { kind: 'region', mirror_subscription_id: mirrorA.subscription_id, ...slotA },
    });

    assert.ok(!host.displays.get(regB.subscription_id)?.regionScreencast, 'foreground Tab B uses native X11 region capture');
    assert.equal(host.displays.get(regA.subscription_id)?.regionScreencast, true, 'background Tab A uses screencast region capture');

    // Measure background Tab A rAF & timers while Tab B is foreground AND collect live frames from BOTH!
    const beforeA = await evalTab(openA.tab_id, '({ raf: window.__raf, timer: window.__timer })');
    const [framesA, framesB] = await Promise.all([
      collectFrames(host, regA.subscription_id, scopeA, 4),
      collectFrames(host, regB.subscription_id, scopeB, 4),
    ]);
    await delay(500);
    const afterA = await evalTab(openA.tab_id, '({ raf: window.__raf, timer: window.__timer })');
    assert.ok(framesA >= 4, `background Tab A must deliver live region frames simultaneously (got ${framesA})`);
    assert.ok(framesB >= 4, `foreground Tab B must deliver live region frames simultaneously (got ${framesB})`);
    assert.ok(afterA.raf - beforeA.raf >= 10, `background Tab A rAF must stay unthrottled (delta=${afterA.raf - beforeA.raf})`);
    assert.ok(afterA.timer - beforeA.timer >= 8, `background Tab A timers must stay unthrottled (delta=${afterA.timer - beforeA.timer})`);

    // Now switch foreground to Tab A via show_tab; Tab B moves to background and can re-subscribe simultaneously.
    await host.request({ op: 'unsubscribe', subscription_id: regB.subscription_id, generation: host.generation, observed_by: scopeB });
    await host.request({ op: 'show_tab', tab_id: openA.tab_id, generation: host.generation, observed_by: scopeA });
    assert.equal(await host.nativeFront(host.tabs.get(openA.tab_id)), true, 'Tab A is now foreground');
    assert.equal(await host.nativeFront(host.tabs.get(openB.tab_id)), false, 'Tab B is now background');

    const regB2 = await host.request({
      op: 'display_subscribe', tab_id: openB.tab_id, generation: host.generation, observed_by: scopeB,
      codecs: ['png', 'avc1.420033'], bitrate: 2_000_000, device_scale_factor: 1,
      target: { kind: 'region', mirror_subscription_id: mirrorB.subscription_id, ...slotB },
    });
    assert.equal(host.displays.get(regB2.subscription_id)?.regionScreencast, true, 'newly backgrounded Tab B uses screencast region capture');
    const [framesA2, framesB2] = await Promise.all([
      collectFrames(host, regA.subscription_id, scopeA, 3),
      collectFrames(host, regB2.subscription_id, scopeB, 3),
    ]);
    assert.ok(framesA2 >= 3 && framesB2 >= 3, `both tabs stay live after foreground switch (A=${framesA2}, B=${framesB2})`);
  } finally {
    await host.stop();
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true });
    server.closeAllConnections?.();
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true });
  }
});

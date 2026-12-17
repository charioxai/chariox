// Row 871: one kernel Chrome, one Chrome window per watched view (same profile),
// unwatched Tabs stay warm and send nothing, agents never open or front windows.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, rm } from 'node:fs/promises';
import path from 'node:path';
import { KernelBrowserHost } from './kernel-browser-host.mjs';
import { HostChromium } from './kernel-browser-process.mjs';

assert(process.env.CHARIOX_MDACCESS_DRILL_ROOT, 'explicit disposable root required');

function pageHtml(label, bg) {
  return `<!doctype html><meta charset="utf-8"><title>${label}</title>
  <body style="margin:0;background:${bg};color:#fff;font:700 48px monospace;display:flex;align-items:center;justify-content:center;height:100vh">
    <div id="counter">${label}:0</div>
    <script>
      window.__label = ${JSON.stringify(label)};
      window.__ticks = 0;
      const el = document.getElementById('counter');
      function tick() {
        window.__ticks++;
        el.textContent = window.__label + ':' + window.__ticks;
        requestAnimationFrame(tick);
      }
      requestAnimationFrame(tick);
    </script>
  </body>`;
}

async function withLiveBrowser(run) {
  const base = process.env.CHARIOX_MDACCESS_DRILL_ROOT;
  const root = await mkdtemp(path.join(base, 'row871-'));
  const apps = await mkdtemp(path.join(base, 'row871-apps-'));
  const server = createServer((req, res) => {
    res.setHeader('Content-Type', 'text/html');
    if (req.url === '/person') res.end(pageHtml('PERSON', '#103060'));
    else if (req.url === '/room1') res.end(pageHtml('ROOM1', '#106030'));
    else if (req.url === '/room2') res.end(pageHtml('ROOM2', '#601030'));
    else res.end(pageHtml('AGENT', '#333333'));
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const origin = `http://127.0.0.1:${server.address().port}`;
  const env = { ...process.env, CHARIOX_KERNEL_BROWSER_DISPLAY: '1', CHARIOX_KERNEL_BROWSER_MIRROR: '1' };
  const host = new KernelBrowserHost(root, {
    appStorageRoot: apps,
    chromium: new HostChromium(root, { appStorageRoot: apps, environment: env }),
  });

  const evaluate = async (tabId, expression) => {
    const stored = host.tabs.get(tabId);
    const { connection, sessionId } = await host.browser.resolvePageTarget(stored.target_id);
    const reply = await connection.send('Runtime.evaluate', { expression, returnByValue: true }, sessionId);
    return reply.result.value;
  };
  const waitReady = async tabId => {
    for (let i = 0; i < 200; i++) {
      if (await evaluate(tabId, "document.readyState === 'complete' && window.__ticks > 0").catch(() => false)) return;
      await new Promise(resolve => setTimeout(resolve, 25));
    }
    throw new Error(`tab ${tabId} did not become ready`);
  };
  const open = async (url, extra = {}) => {
    const res = await host.request({ op: 'open', url, ...extra });
    await waitReady(res.tab_id);
    return res;
  };
  const normalWindowCount = async () => host.tabGroups.evaluate(`(async () => (await chrome.windows.getAll({ windowTypes: ["normal"] })).length)()`);

  try {
    await run({ host, open, origin, evaluate, normalWindowCount });
  } finally {
    await host.stop();
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true });
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true });
    await rm(apps, { recursive: true, force: true });
  }
}

test('row 871 live Chrome: 3 simultaneous watched views get 3 normal windows in 1 Chrome, unwatched stays warm, agent never opens or fronts windows', () =>
  withLiveBrowser(async ({ host, open, origin, evaluate, normalWindowCount }) => {
    const tPerson = await open(`${origin}/person`);
    const tRoom1 = await open(`${origin}/room1`);
    const tRoom2 = await open(`${origin}/room2`);
    const browserPidBefore = host.chromium.browserPid;
    assert.ok(Number.isSafeInteger(browserPidBefore) && browserPidBefore > 1);
    assert.equal(await normalWindowCount(), 1, 'before watching, all Tabs share 1 Chrome window');

    const subscribe = (tabId, scope, focused) =>
      host.request({
        op: 'display_subscribe',
        tab_id: tabId,
        generation: host.generation,
        codecs: ['png', 'avc1.420033'],
        bitrate: 4_000_000,
        device_scale_factor: 1,
        focused,
        observed_by: scope,
      });

    // Watch all 3 views simultaneously (Main Browser + Room 1 + Room 2)
    const subPerson = await subscribe(tPerson.tab_id, 'view-person', true);
    const subRoom1 = await subscribe(tRoom1.tab_id, 'view-room1', false);
    const subRoom2 = await subscribe(tRoom2.tab_id, 'view-room2', false);

    assert.equal(host.chromium.browserPid, browserPidBefore, 'still one kernel Chrome process (same profile)');
    assert.equal(await normalWindowCount(), 3, '2 Rooms + main Browser = 3 normal Chrome windows');

    // Distinct X11 windows bound for all 3 streams
    const xids = [subPerson, subRoom1, subRoom2].map(s => host.displays.get(s.subscription_id)?.regionWindow?.xid);
    assert.equal(new Set(xids.filter(Boolean)).size, 3, `expected 3 distinct X11 window IDs, got ${JSON.stringify(xids)}`);

    // Pull live frames concurrently from all 3 watched views
    const pullFrames = async (sub, scope, count = 3) => {
      let after = 0;
      const received = [];
      for (let attempt = 0; attempt < 30 && received.length < count; attempt++) {
        const res = await host.request({
          op: 'screenshot',
          display_subscription_id: sub.subscription_id,
          generation: host.generation,
          after_sequence: after,
          observed_by: scope,
          bound_frames: true,
        });
        if (res.frame_sent && res.display_frame) {
          after = res.display_frame.sequence;
          received.push(res.display_frame);
        } else {
          await new Promise(r => setTimeout(r, 30));
        }
      }
      return received;
    };

    const [framesP, framesR1, framesR2] = await Promise.all([
      pullFrames(subPerson, 'view-person', 3),
      pullFrames(subRoom1, 'view-room1', 3),
      pullFrames(subRoom2, 'view-room2', 3),
    ]);
    assert.ok(framesP.length >= 2, `person view received ${framesP.length} live frames`);
    assert.ok(framesR1.length >= 2, `room1 view received ${framesR1.length} live frames`);
    assert.ok(framesR2.length >= 2, `room2 view received ${framesR2.length} live frames`);

    // Agent opens a 4th Tab -> MUST NOT create a 4th Chrome window or front/disturb any watched window
    const tAgent = await open(`${origin}/agent`, { focused_agent: true, _agent_input: true, observed_by: 'agent:a1' });
    assert.equal(await normalWindowCount(), 3, 'agent open never creates a Chrome window');
    assert.equal(host.displays.get(subPerson.subscription_id)?.regionWindow?.isCurrent(), true);
    assert.equal(host.displays.get(subRoom1.subscription_id)?.regionWindow?.isCurrent(), true);
    assert.equal(host.displays.get(subRoom2.subscription_id)?.regionWindow?.isCurrent(), true);

    // Unsubscribe Room 1 -> Window retires (3 -> 2), Tab stays alive & warm in main (JS state preserved!)
    const ticksBeforeUnwatch = await evaluate(tRoom1.tab_id, 'window.__ticks');
    await host.request({
      op: 'unsubscribe',
      subscription_id: subRoom1.subscription_id,
      generation: host.generation,
      observed_by: 'view-room1',
    });
    assert.equal(await normalWindowCount(), 2, 'unwatched view retires its Chrome window');
    assert.equal(host.displays.has(subRoom1.subscription_id), false, 'unwatched stream sends nothing');
    assert.ok(host.tabs.has(tRoom1.tab_id), 'unwatched Tab stays open');
    const ticksAfterUnwatch = await evaluate(tRoom1.tab_id, 'window.__ticks');
    assert.ok(ticksAfterUnwatch >= ticksBeforeUnwatch && ticksBeforeUnwatch > 0, `unwatched Tab stayed warm without reload (${ticksBeforeUnwatch} -> ${ticksAfterUnwatch})`);

    // Cleanly unsubscribe remaining streams
    await host.request({ op: 'unsubscribe', subscription_id: subRoom2.subscription_id, generation: host.generation, observed_by: 'view-room2' });
    await host.request({ op: 'unsubscribe', subscription_id: subPerson.subscription_id, generation: host.generation, observed_by: 'view-person' });
    assert.equal(await normalWindowCount(), 1, 'all dedicated watched windows retired back to 1 main window');
    assert.ok(host.tabs.has(tAgent.tab_id));
  }));

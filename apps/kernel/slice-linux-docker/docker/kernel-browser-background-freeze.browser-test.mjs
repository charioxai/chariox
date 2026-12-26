// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1484: an unwatched background Tab behind an actively watched foreground Tab
// must freeze after backgroundFreezeMs (including when its hidden Mirror2 stream
// is still within hideGraceMs), stop timers/rAF, and wake cleanly on return.
import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { existsSync } from 'node:fs';
import { mkdtemp, mkdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { KernelBrowserHost } from './kernel-browser-host.mjs';
import { createRegionDisplay } from './kernel-browser-region-display.mjs';
import { connectCdpPipe } from './kernel-browser-cdp-pipe.mjs';

const CHROME_BIN = [
  process.env.CHARIOX_KERNEL_BROWSER_EXECUTABLE,
  '/usr/bin/chromium',
  '/usr/bin/chromium-browser',
  '/usr/bin/google-chrome',
  '/usr/bin/google-chrome-stable',
].find(p => p && existsSync(p));

function chromium(root) {
  return {
    child: null,
    async start() {
      assert(CHROME_BIN, 'Chromium binary required');
      const profile = path.join(root, 'profile');
      await mkdir(profile, { recursive: true, mode: 0o700 });
      this.child = spawn(CHROME_BIN, [
        `--user-data-dir=${profile}`, '--remote-debugging-pipe', '--no-first-run',
        '--no-default-browser-check', '--headless=new', '--no-sandbox', 'about:blank',
      ], { stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe'] });
      const connection = connectCdpPipe(this.child.stdio[3], this.child.stdio[4]);
      this.child.once('exit', () => { void connection.close(); });
      await connection.send('Browser.getVersion', {}, undefined, { timeoutMs: 20_000 });
      return connection;
    },
    async stop() {
      const child = this.child;
      this.child = null;
      if (child && child.exitCode === null && child.signalCode === null) {
        child.kill('SIGKILL');
        await new Promise(resolve => child.once('exit', resolve));
      }
    },
  };
}

const TICK_PAGE = `<!doctype html><html><head><title>R1484-TICK</title></head><body>
<div id="out">0</div>
<script>
window.__ticks = 0;
window.__raf = 0;
window.__lastTick = performance.now();
window.__maxGapMs = 0;
setInterval(() => {
  const now = performance.now();
  const gap = now - window.__lastTick;
  if (gap > window.__maxGapMs) window.__maxGapMs = gap;
  window.__lastTick = now;
  window.__ticks++;
  document.getElementById('out').textContent = String(window.__ticks) + ':' + String(window.__raf);
}, 100);
function step() { window.__raf++; requestAnimationFrame(step); }
requestAnimationFrame(step);
</script></body></html>`;

const STATIC_PAGE = `<!doctype html><html><head><title>FG-STATIC</title></head><body><h1>Foreground</h1></body></html>`;

async function withHost(options, run) {
  const base = process.env.CHARIOX_MDACCESS_DRILL_ROOT || tmpdir();
  const root = await mkdtemp(path.join(base, 'r1484-'));
  const apps = await mkdtemp(path.join(base, 'r1484-apps-'));
  const server = createServer((req, res) => {
    res.setHeader('Content-Type', 'text/html');
    res.end(req.url?.startsWith('/tick') ? TICK_PAGE : STATIC_PAGE);
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const origin = `http://127.0.0.1:${server.address().port}`;
  const host = new KernelBrowserHost(root, {
    appStorageRoot: apps,
    chromium: chromium(root),
    ...options,
  });
  let reqId = 1;
  const call = async (params, { signal } = {}) => {
    const reply = await host.handle({ id: reqId++, method: 'host.browser', params }, { signal });
    if (!reply.ok) throw Object.assign(new Error(`${reply.error?.code}: ${reply.error?.message}`), { code: reply.error?.code });
    return reply.result;
  };
  const evaluate = async (tabId, expression) => {
    const tab = host.tabs.get(tabId);
    const { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id);
    const reply = await connection.send('Runtime.evaluate', { expression, returnByValue: true }, sessionId);
    return reply.result?.value;
  };
  const waitFor = async (fn, timeoutMs = 8_000, stepMs = 50) => {
    const end = Date.now() + timeoutMs;
    while (Date.now() < end) {
      if (await fn()) return true;
      await new Promise(resolve => setTimeout(resolve, stepMs));
    }
    return false;
  };
  try {
    await run({ host, call, evaluate, waitFor, origin });
  } finally {
    await host.stop();
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true });
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true, maxRetries: 5 });
    await rm(apps, { recursive: true, force: true, maxRetries: 5 });
  }
}

test('Row 1484: background tab with hidden warm Mirror2 stream freezes while foreground tab is actively watched (show_tab before flush)', () => withHost(
  { shownIdleMs: 60_000, unwatchedMediaPauseMs: 500, backgroundFreezeMs: 1_500, backgroundIdleMs: 30_000 },
  async ({ host, call, evaluate, waitFor, origin }) => {
    const bgOpen = await call({ op: 'open', url: `${origin}/tick` });
    const bgTabId = bgOpen.tab_id;
    const bgTargetId = host.tabs.get(bgTabId).target_id;
    assert.ok(await waitFor(() => evaluate(bgTabId, 'window.__ticks >= 3').catch(() => false)), 'tick page started');

    const bgSub = await call({
      op: 'mirror_subscribe', tab_id: bgTabId, generation: host.generation,
      device_scale_factor: 1, wire: 2, observed_by: 'viewer:main',
    });
    const bgP1 = await call({
      op: 'mirror_next', subscription_id: bgSub.subscription_id, generation: host.generation,
      after_sequence: 0, drift_nodes: [], wait_ms: 2_000, observed_by: 'viewer:main',
    });
    assert.ok(bgP1.sequence >= 1);

    // Ordering A: user switches to foreground Tab B BEFORE Tab A's mirror2.rest() flush arrives.
    const fgOpen = await call({ op: 'open', url: `${origin}/fg` });
    const fgTabId = fgOpen.tab_id;
    const fgTargetId = host.tabs.get(fgTabId).target_id;
    await call({ op: 'show_tab', tab_id: fgTabId, generation: host.generation });
    assert.equal(host.activeTarget, fgTargetId);

    // Tab A's viewer hides (mirror2.rest() sends flush:true and keeps 1 resting long-poll inside hideGraceMs).
    const bgFlush = await call({
      op: 'mirror_next', subscription_id: bgSub.subscription_id, generation: host.generation,
      after_sequence: bgP1.sequence, drift_nodes: [], wait_ms: 0, flush: true, observed_by: 'viewer:main',
    });
    const bgSeq = bgFlush.sequence;

    // Tab B's viewer subscribes and keeps continuous mirror_next long-polls in flight.
    const fgSub = await call({
      op: 'mirror_subscribe', tab_id: fgTabId, generation: host.generation,
      device_scale_factor: 1, wire: 2, observed_by: 'viewer:main',
    });
    const fgP1 = await call({
      op: 'mirror_next', subscription_id: fgSub.subscription_id, generation: host.generation,
      after_sequence: 0, drift_nodes: [], wait_ms: 2_000, observed_by: 'viewer:main',
    });

    const pollAbort = new AbortController();
    const fgPoll1 = call({
      op: 'mirror_next', subscription_id: fgSub.subscription_id, generation: host.generation,
      after_sequence: fgP1.sequence, drift_nodes: [], wait_ms: 15_000, observed_by: 'viewer:main',
    }, { signal: pollAbort.signal }).catch(err => ({ _err: err }));
    const fgPoll2 = call({
      op: 'mirror_next', subscription_id: fgSub.subscription_id, generation: host.generation,
      after_sequence: fgP1.sequence, drift_nodes: [], wait_ms: 15_000, observed_by: 'viewer:main',
    }, { signal: pollAbort.signal }).catch(err => ({ _err: err }));
    let bgPollErr = null;
    const bgPoll = (async () => {
      let seq = bgSeq;
      while (!pollAbort.signal.aborted) {
        try {
          const pkt = await call({
            op: 'mirror_next', subscription_id: bgSub.subscription_id, generation: host.generation,
            after_sequence: seq, drift_nodes: [], wait_ms: 4_000, observed_by: 'viewer:main',
          }, { signal: pollAbort.signal });
          if (pkt?.sequence) seq = Math.max(seq, pkt.sequence);
        } catch (err) {
          if (!pollAbort.signal.aborted) bgPollErr = err;
          break;
        }
      }
    })();

    try {
      const froze = await waitFor(() => host.frozenTargets.has(bgTargetId), 5_000, 100);
      assert.equal(froze, true, `background tab must freeze within backgroundFreezeMs (running=${host.running}, bgHeld=${host.backgroundHolds.has(bgTargetId)}, watched=${host.isTabWatched(bgTabId)})`);
      assert.equal(host.frozenTargets.has(fgTargetId), false, 'watched foreground tab must stay active');
      assert.equal(host.backgroundHolds.has(bgTargetId), false, 'hidden background tab must not hold captureBackgroundRenderer');
      assert.equal(host.mirror.streams.get(bgSub.subscription_id)?.releaseRender, null, 'hidden background stream must release focus emulation');

      // Dwell 2.2 s while frozen so any running timer would advance ~22 ticks with maxGapMs ~100 ms.
      await new Promise(resolve => setTimeout(resolve, 2_200));
      assert.equal(host.frozenTargets.has(bgTargetId), true, 'background tab stays frozen during dwell');
      assert.equal(bgPollErr, null, `hidden warm mirror_next must not fail while frozen: ${bgPollErr?.message}`);

      // Switch back to Tab A: must wake cleanly and reveal the real multi-second freeze gap.
      await call({ op: 'show_tab', tab_id: bgTabId, generation: host.generation });
      assert.equal(host.frozenTargets.has(bgTargetId), false, 'show_tab wakes frozen background tab');
      const statsAfterWake = await evaluate(bgTabId, '({ ticks: window.__ticks, raf: window.__raf, maxGapMs: Math.round(window.__maxGapMs) })');
      await new Promise(resolve => setTimeout(resolve, 500));
      const statsResumed = await evaluate(bgTabId, '({ ticks: window.__ticks, raf: window.__raf, maxGapMs: Math.round(window.__maxGapMs) })');

      assert.ok(statsResumed.maxGapMs >= 1_500, `timers must actually freeze in real Chrome (maxGapMs=${statsResumed.maxGapMs}ms, ticks=${statsAfterWake.ticks}->${statsResumed.ticks})`);
      assert.ok(statsResumed.ticks > statsAfterWake.ticks, `timers must resume after waking (${statsAfterWake.ticks} -> ${statsResumed.ticks})`);
    } finally {
      pollAbort.abort();
      await Promise.allSettled([fgPoll1, fgPoll2, bgPoll]);
      await call({ op: 'mirror_close', subscription_id: fgSub.subscription_id, generation: host.generation, observed_by: 'viewer:main' }).catch(() => {});
      await call({ op: 'mirror_close', subscription_id: bgSub.subscription_id, generation: host.generation, observed_by: 'viewer:main' }).catch(() => {});
    }
  },
));

test('Row 1484: background tab freezes when flush:true arrives before show_tab and wakes cleanly on 2-credit mirror2.wake()', () => withHost(
  { shownIdleMs: 60_000, unwatchedMediaPauseMs: 500, backgroundFreezeMs: 1_200, backgroundIdleMs: 30_000 },
  async ({ host, call, evaluate, waitFor, origin }) => {
    const bgOpen = await call({ op: 'open', url: `${origin}/tick` });
    const bgTabId = bgOpen.tab_id;
    const bgTargetId = host.tabs.get(bgTabId).target_id;
    assert.ok(await waitFor(() => evaluate(bgTabId, 'window.__ticks >= 2').catch(() => false)), 'tick page started');

    const bgSub = await call({
      op: 'mirror_subscribe', tab_id: bgTabId, generation: host.generation,
      device_scale_factor: 1, wire: 2, observed_by: 'viewer:main',
    });
    const bgP1 = await call({
      op: 'mirror_next', subscription_id: bgSub.subscription_id, generation: host.generation,
      after_sequence: 0, drift_nodes: [], wait_ms: 2_000, observed_by: 'viewer:main',
    });

    // Ordering B: flush:true arrives BEFORE Tab B becomes activeTarget.
    const bgFlush = await call({
      op: 'mirror_next', subscription_id: bgSub.subscription_id, generation: host.generation,
      after_sequence: bgP1.sequence, drift_nodes: [], wait_ms: 0, flush: true, observed_by: 'viewer:main',
    });
    const fgOpen = await call({ op: 'open', url: `${origin}/fg` });
    const fgTabId = fgOpen.tab_id;
    const fgSub = await call({
      op: 'mirror_subscribe', tab_id: fgTabId, generation: host.generation,
      device_scale_factor: 1, wire: 2, observed_by: 'viewer:main',
    });
    const fgP1 = await call({
      op: 'mirror_next', subscription_id: fgSub.subscription_id, generation: host.generation,
      after_sequence: 0, drift_nodes: [], wait_ms: 2_000, observed_by: 'viewer:main',
    });

    const pollAbort = new AbortController();
    const fgPoll = call({
      op: 'mirror_next', subscription_id: fgSub.subscription_id, generation: host.generation,
      after_sequence: fgP1.sequence, drift_nodes: [], wait_ms: 15_000, observed_by: 'viewer:main',
    }, { signal: pollAbort.signal }).catch(() => null);

    try {
      const froze = await waitFor(() => host.frozenTargets.has(bgTargetId), 5_000, 100);
      assert.equal(froze, true, 'background tab must freeze when flush arrived before open/show_tab');
      assert.equal(host.backgroundHolds.has(bgTargetId), false, 'holdWatchedBackground must not take backgroundHolds for hidden stream');

      await new Promise(resolve => setTimeout(resolve, 1_800));
      assert.equal(host.frozenTargets.has(bgTargetId), true);

      // Wake via 2 concurrent mirror_next credits (mirror2.wake()) even BEFORE show_tab.
      const w1 = call({
        op: 'mirror_next', subscription_id: bgSub.subscription_id, generation: host.generation,
        after_sequence: bgFlush.sequence, drift_nodes: [], wait_ms: 2_000, observed_by: 'viewer:main',
      });
      const w2 = call({
        op: 'mirror_next', subscription_id: bgSub.subscription_id, generation: host.generation,
        after_sequence: bgFlush.sequence, drift_nodes: [], wait_ms: 2_000, observed_by: 'viewer:main',
      });
      const [pA, pB] = await Promise.all([w1, w2]);
      assert.ok(pA.sequence >= bgFlush.sequence && pB.sequence >= bgFlush.sequence, 'woken mirror stream delivers live packets');
      assert.equal(host.frozenTargets.has(bgTargetId), false, '2-credit wake unfreezes the hidden tab');
      assert.ok(host.mirror.streams.get(bgSub.subscription_id)?.releaseRender, 'woken mirror stream re-acquires render hold');

      const maxGapMs = await evaluate(bgTabId, 'Math.round(window.__maxGapMs)');
      assert.ok(maxGapMs >= 1_200, `real Chrome timers actually froze before wake (maxGapMs=${maxGapMs}ms)`);
    } finally {
      pollAbort.abort();
      await fgPoll;
      await call({ op: 'mirror_close', subscription_id: fgSub.subscription_id, generation: host.generation, observed_by: 'viewer:main' }).catch(() => {});
      await call({ op: 'mirror_close', subscription_id: bgSub.subscription_id, generation: host.generation, observed_by: 'viewer:main' }).catch(() => {});
    }
  },
));

test('Row 1826: resting Mirror2 stream on activeTarget (dark screen) stays watched and does not freeze', () => withHost(
  { shownIdleMs: 1_200, unwatchedMediaPauseMs: 500, backgroundFreezeMs: 1_200, backgroundIdleMs: 30_000 },
  async ({ host, call, evaluate, waitFor, origin }) => {
    const fgOpen = await call({ op: 'open', url: `${origin}/tick` });
    const fgTabId = fgOpen.tab_id;
    const fgTargetId = host.tabs.get(fgTabId).target_id;
    assert.ok(await waitFor(() => evaluate(fgTabId, 'window.__ticks >= 2').catch(() => false)), 'tick page started');

    const fgSub = await call({
      op: 'mirror_subscribe', tab_id: fgTabId, generation: host.generation,
      device_scale_factor: 1, wire: 2, observed_by: 'viewer:main',
    });
    const fgP1 = await call({
      op: 'mirror_next', subscription_id: fgSub.subscription_id, generation: host.generation,
      after_sequence: 0, drift_nodes: [], wait_ms: 2_000, observed_by: 'viewer:main',
    });
    // Screen goes dark: viewer sends flush:true on activeTarget without switching tabs.
    await call({
      op: 'mirror_next', subscription_id: fgSub.subscription_id, generation: host.generation,
      after_sequence: fgP1.sequence, drift_nodes: [], wait_ms: 0, flush: true, observed_by: 'viewer:main',
    });
    assert.equal(host.activeTarget, fgTargetId);
    assert.equal(host.isTabWatched(fgTabId), true, 'resting stream on activeTarget stays watched while screen is dark');
    assert.equal(host.watched(), true, 'host.watched() stays true for resting activeTarget stream');

    await new Promise(resolve => setTimeout(resolve, 2_200));
    assert.equal(host.frozenTargets.has(fgTargetId), false, 'activeTarget with dark-screen resting stream must not freeze');
    await call({ op: 'mirror_close', subscription_id: fgSub.subscription_id, generation: host.generation, observed_by: 'viewer:main' });
  },
));

test('Row 1484: parked tab_display (visible_page region) releases inputCapture focus emulation so real Chrome actually freezes the background tab', () => withHost(
  { shownIdleMs: 60_000, unwatchedMediaPauseMs: 500, backgroundFreezeMs: 1_200, backgroundIdleMs: 30_000 },
  async ({ host, call, evaluate, waitFor, origin }) => {
    const bgOpen = await call({ op: 'open', url: `${origin}/tick` });
    const bgTabId = bgOpen.tab_id;
    const bgTab = host.tabs.get(bgTabId);
    const bgTargetId = bgTab.target_id;
    assert.ok(await waitFor(() => evaluate(bgTabId, 'window.__ticks >= 3').catch(() => false)), 'tick page started');

    const bgSub = await call({
      op: 'mirror_subscribe', tab_id: bgTabId, generation: host.generation,
      device_scale_factor: 1, wire: 2, observed_by: 'viewer:main',
    });
    const bgP1 = await call({
      op: 'mirror_next', subscription_id: bgSub.subscription_id, generation: host.generation,
      after_sequence: 0, drift_nodes: [], wait_ms: 2_000, observed_by: 'viewer:main',
    });

    // Warm a headed-style tab_display (visible_page) via createRegionDisplay, which acquires inputCapture.hold(),
    // then park it via display_park(true) exactly as BrowserNavigationTransition.warm() does in the real UI.
    class FakeCapture {
      constructor() { this.region = { css_width: 1280, css_height: 800 }; this.parked = false; }
      async start() {}
      park(value) { this.parked = Boolean(value); }
      async close() {}
    }
    const tabDisplayRes = await createRegionDisplay({
      host,
      command: { codecs: ['png', 'avc1.420033'], bitrate: 2_000_000, device_scale_factor: 1, tab_display: true },
      scope: 'viewer:main',
      target: { kind: 'visible_page' },
      lease: { binding_id: 'b-tab-display', document_id: bgTab.document_id, sequence: 1, isAlive: () => true, isCurrent: async () => true, close: async () => {} },
      args: {},
      window: { scale: 1, isCurrent: () => true },
      tab: bgTab,
      policy: host.protection,
      generation: host.generation,
      Capture: FakeCapture,
    });
    const tabDisplayStream = host.displays.get(tabDisplayRes.subscription_id);
    tabDisplayStream.tabDisplay = true;
    await call({
      op: 'display_park', subscription_id: tabDisplayRes.subscription_id, generation: host.generation,
      parked: true, observed_by: 'viewer:main',
    });

    // Switch to foreground Tab B and rest Tab A's Mirror2 stream.
    const fgOpen = await call({ op: 'open', url: `${origin}/fg` });
    const fgTabId = fgOpen.tab_id;
    await call({ op: 'show_tab', tab_id: fgTabId, generation: host.generation });
    await call({
      op: 'mirror_next', subscription_id: bgSub.subscription_id, generation: host.generation,
      after_sequence: bgP1.sequence, drift_nodes: [], wait_ms: 0, flush: true, observed_by: 'viewer:main',
    });

    const { sessionId: bgSessionId } = await host.browser.resolvePageTarget(bgTargetId);
    try {
      const froze = await waitFor(() => host.frozenTargets.has(bgTargetId), 5_000, 100);
      assert.equal(froze, true, 'background tab with parked tab_display must freeze');
      assert.equal(host.browser.inputCapture.isHeld(bgSessionId), false, 'parked tab_display must not keep focus emulation held while background tab is frozen');

      // Dwell 2.2 s while frozen: real Chrome timers AND rAF must actually stop!
      await new Promise(resolve => setTimeout(resolve, 2_200));

      // Wake Tab A and verify real Chrome had a >= 1500 ms timer freeze gap.
      await call({ op: 'show_tab', tab_id: bgTabId, generation: host.generation });
      const statsAfterWake = await evaluate(bgTabId, '({ ticks: window.__ticks, raf: window.__raf, maxGapMs: Math.round(window.__maxGapMs) })');
      assert.ok(statsAfterWake.maxGapMs >= 1_500, `real Chrome timers must actually freeze with parked tab_display (maxGapMs=${statsAfterWake.maxGapMs}ms, ticks=${statsAfterWake.ticks}, raf=${statsAfterWake.raf})`);

      // Unparking tab_display re-acquires inputCapture.hold cleanly; closing releases it.
      await call({
        op: 'display_park', subscription_id: tabDisplayRes.subscription_id, generation: host.generation,
        parked: false, observed_by: 'viewer:main',
      });
      assert.equal(host.browser.inputCapture.isHeld(bgSessionId), true, 'unparked tab_display re-acquires render hold');
    } finally {
      await call({ op: 'unsubscribe', subscription_id: tabDisplayRes.subscription_id, generation: host.generation, observed_by: 'viewer:main' }).catch(() => {});
      await call({ op: 'mirror_close', subscription_id: bgSub.subscription_id, generation: host.generation, observed_by: 'viewer:main' }).catch(() => {});
    }
    const cleared = await waitFor(() => !host.browser.inputCapture.displayLeases.has(bgSessionId), 2_000, 25);
    assert.equal(cleared, true, 'closing both streams leaves zero inputCapture leases');
  },
));

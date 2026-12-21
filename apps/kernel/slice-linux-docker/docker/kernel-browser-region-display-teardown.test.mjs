// Row 1449: verify createRegionDisplay tears down chromeWindows/source listeners if stream.close()
// runs synchronously during startup or a later registration/armDisplayExpiry step throws.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createRegionDisplay } from './kernel-browser-region-display.mjs';

function makeHost({ throwInOnRetire = false, closeInWatch = false } = {}) {
  let unwatchCalls = 0;
  let offBandCalls = 0;
  let offWindowCalls = 0;
  let sourceClosed = 0;
  let leaseClosed = 0;
  const displays = new Map();
  let streamRef = null;

  const host = {
    generation: 1,
    protection: { unknown: false, targets: [] },
    displays,
    timing: Object.assign(() => {}, { event: () => {} }),
    chromium: { display: {}, scale: 1, browserPid: 100 },
    browser: {
      currentPageFrame: () => ({ connection: {}, sessionId: 's1', frame: { loaderId: 'doc1' } }),
      inputCapture: { hold: async () => async () => {} },
    },
    chromeWindows: {
      watch() {
        if (closeInWatch) {
          streamRef = [...displays.values()][0];
          void streamRef.close();
        }
        return () => { unwatchCalls++; };
      },
      observeBand() {},
      onRetire() {
        if (throwInOnRetire) throw new Error('onRetire boom');
        return () => { offWindowCalls++; };
      },
    },
    armDisplayExpiry() {},
    removeDisplay: async id => { await displays.get(id)?.close(); },
  };

  class Capture {
    constructor() {
      this.region = { css_width: 800, css_height: 600 };
    }
    async start() { return this; }
    async close() { sourceClosed++; }
    windows() { return []; }
    onWindowsChanged() { return () => {}; }
    subscribe() { return () => { offBandCalls++; }; }
  }

  const command = {
    tab_id: 'tab-1',
    generation: 1,
    bitrate: 2_000_000,
    device_scale_factor: 1,
    codecs: ['png', 'avc1.420033'],
  };
  const window = { scale: 1, pid: 100, isCurrent: () => true };
  const tab = { tab_id: 'tab-1', target_id: 'target-1', document_id: 'doc1' };
  const lease = {
    binding_id: 'bind-1',
    generation: 1,
    document_id: 'doc1',
    sequence: 1,
    isAlive: () => true,
    isCurrent: async () => true,
    close: async () => { leaseClosed++; },
  };

  return {
    host,
    command,
    window,
    tab,
    lease,
    Capture,
    counts: () => ({ unwatchCalls, offBandCalls, offWindowCalls, sourceClosed, leaseClosed }),
  };
}

test('Row 1449: createRegionDisplay cleans up already-registered watch/band listeners if onRetire throws', async () => {
  const f = makeHost({ throwInOnRetire: true });
  await assert.rejects(
    createRegionDisplay({
      host: f.host,
      command: f.command,
      scope: 'terminal:a',
      target: { kind: 'browser_chrome', window_generation: 1 },
      lease: f.lease,
      args: {},
      window: f.window,
      tab: f.tab,
      policy: f.host.protection,
      generation: 1,
      Capture: f.Capture,
    }),
    /onRetire boom/,
  );
  const c = f.counts();
  assert.equal(c.unwatchCalls, 1, 'watch listener must be torn down when onRetire throws');
  assert.equal(c.offBandCalls, 1, 'band subscribe listener must be torn down when onRetire throws');
  assert.equal(c.sourceClosed, 1);
  assert.equal(c.leaseClosed, 1);
});

test('Row 1449: createRegionDisplay immediately unsubscribes listeners registered after synchronous close during startup', async () => {
  const f = makeHost({ closeInWatch: true });
  await createRegionDisplay({
    host: f.host,
    command: f.command,
    scope: 'terminal:a',
    target: { kind: 'browser_chrome', window_generation: 1 },
    lease: f.lease,
    args: {},
    window: f.window,
    tab: f.tab,
    policy: f.host.protection,
    generation: 1,
    Capture: f.Capture,
  });
  const c = f.counts();
  assert.equal(c.unwatchCalls, 1, 'unwatch must be called when close() ran synchronously during watch()');
  assert.equal(c.offBandCalls, 1, 'offBand must be called immediately if stream already closed');
  assert.equal(c.offWindowCalls, 1, 'offWindow must be called immediately if stream already closed');
});

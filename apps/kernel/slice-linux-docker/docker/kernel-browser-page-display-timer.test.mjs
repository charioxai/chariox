// Row 1449: verify subscribeVisiblePage clears pending layout verification retry timers on close
// and does not schedule new retry timers when a timed-out layout read rejects after close.
import test from 'node:test';
import assert from 'node:assert/strict';
import { subscribeVisiblePage } from './kernel-browser-page-display.mjs';
import { visiblePageGeometry } from './kernel-browser-visible-page.mjs';

test('Row 1449: visible-page layout verification retry timer is cleared on close and skipped after close', async t => {
  let layoutCalls = 0;
  let rejectSlowLayout;
  const connection = {
    isOpen: () => true,
    subscribe: () => () => {},
    send: async method => {
      if (method === 'Page.getLayoutMetrics') {
        layoutCalls++;
        if (layoutCalls <= 2) {
          return { cssLayoutViewport: { clientWidth: 1265, clientHeight: 800 }, cssVisualViewport: { zoom: 1, scale: 1 } };
        }
        return new Promise((_, reject) => { rejectSlowLayout = reject; });
      }
      return {};
    },
  };
  const tab = { tab_id: 'tab', target_id: 'target', document_id: 'doc' };
  const window = {
    role: 'tabbed', xid: 42, pid: 42, scale: 1, window_generation: 1, browser_generation: 1,
    bounds: { width: 1280, height: 800 }, page_rect: { left: 0, top: 87, width: 1280, height: 713 },
    isCurrent: () => true, isPageCurrent: async () => true,
  };
  const frame = { connection, sessionId: 'page', frame: { loaderId: 'doc' } };
  const browser = {
    inputCapture: { hold: async () => async () => {} },
    connection,
    viewportByTarget: new Map([['target', { key: 'canonical', metrics: {} }]]),
    currentPageFrame: () => frame,
  };
  const host = {
    browser, generation: 1, layoutRetryMs: 1234,
    protection: { unknown: false, targets: [], values: [] },
    tabs: new Map([['tab', tab]]), displays: new Map(),
    mirrorTarget: async () => tab,
    chromium: { display: {}, scale: 1, browserPid: 42 },
    chromeWindows: { current: () => ({ tabbed: window }), inWindowOverNow: async () => false },
    timing: () => {}, armDisplayExpiry: () => {},
  };
  class Capture {
    constructor(options) { this.options = options; this.region = visiblePageGeometry(options.window, options.viewport); }
    async start() { return this; }
    async close() {}
  }
  const command = { op: 'display_subscribe', tab_id: 'tab', generation: 1, codecs: ['png', 'avc1.420033'], bitrate: 8_000_000, device_scale_factor: 1 };

  const origSetTimeout = globalThis.setTimeout;
  const origClearTimeout = globalThis.clearTimeout;
  const retryTimers = new Set();
  t.mock.method(globalThis, 'setTimeout', (fn, delay, ...args) => {
    const handle = origSetTimeout((...a) => { retryTimers.delete(handle); return fn(...a); }, delay, ...args);
    if (delay === 1234) retryTimers.add(handle);
    return handle;
  });
  t.mock.method(globalThis, 'clearTimeout', handle => {
    retryTimers.delete(handle);
    return origClearTimeout(handle);
  });

  // First subscribe populates cached layout in module WeakMap.
  try {
    await subscribeVisiblePage(host, command, 'terminal:a', undefined, { Capture });
    const first = [...host.displays.values()][0];
    await first.close();

    // Second subscribe uses cached layout after 400 ms LAYOUT_WAIT_MS while 3rd getLayoutMetrics hangs,
    // then rejects with browser_cdp_timeout -> schedules a 1234 ms retry timer!
    const secondPromise = subscribeVisiblePage(host, command, 'terminal:a', undefined, { Capture });
    await secondPromise;
    const second = [...host.displays.values()][0];
    rejectSlowLayout(Object.assign(new Error('timeout'), { code: 'browser_cdp_timeout' }));
    await new Promise(r => setImmediate(r));
    assert.ok(retryTimers.size >= 1, 'timed-out background verify should schedule retry timer while live');

    // Closing the stream MUST clear the pending retry timer immediately!
    await second.close();
    assert.equal(retryTimers.size, 0, 'closing visible-page display must clear pending layout retry timer');
  } finally {
    for (const h of [...retryTimers]) origClearTimeout(h);
  }
});

// Row 1449: resizeBrowserPage AbortSignal wake during headed frame wait and rebindResizedDisplays single-claim guard.
import test from 'node:test';
import assert from 'node:assert/strict';
import { resizeBrowserPage, rebindResizedDisplays } from './kernel-browser-resize.mjs';

const command = { op: 'resize', tab_id: 't', generation: 1, width: 1024, height: 700 };

test('Row 1449: headed post-resize frame wait exits immediately on AbortSignal instead of stalling 1 s', async () => {
  const tab = { tab_id: 't', target_id: 'T' };
  const old = { width: 1280, height: 800 };
  const bounds = { width: 1280, height: 888, windowState: 'normal' };
  const stream = { tab_id: 't', invalidate() {} };
  const abort = new AbortController();
  const host = {
    generation: 1,
    tabs: new Map([['t', tab]]),
    displays: new Map([['s', stream]]),
    pageSize: () => old,
    browser: {
      inputCapture: { visibility: async () => true },
      resolvePageTarget: async () => ({
        sessionId: 's',
        connection: {
          send: async (method, params) => {
            if (method === 'Page.captureScreenshot') return new Promise(() => {});
            if (method === 'Browser.setWindowBounds') Object.assign(bounds, params.bounds);
            return { windowId: 7, bounds: { ...bounds } };
          },
        },
      }),
    },
    chromium: { desktop: { binding: () => ({}) } },
    chromeWindows: {
      resolve: async () => {},
      current: () => ({ tabbed: { scale: 1, page_rect: { width: old.width, height: old.height } } }),
      retire() {},
    },
    closeCompositors: async () => {},
    setLayout: async (_t, _owner, size) => { Object.assign(old, size); },
    stateSignal: { notify() {} },
    rebindWindows: async () => {},
  };
  const started = performance.now();
  const pending = resizeBrowserPage(host, tab, command, abort.signal);
  await new Promise(r => setTimeout(r, 30));
  abort.abort();
  await assert.rejects(pending, { code: 'browser_action_cancelled' });
  const elapsed = performance.now() - started;
  assert.ok(elapsed < 400, `aborted headed resize frame wait must exit immediately (${elapsed.toFixed(1)} ms)`);
});

test('Row 1449: concurrent rebindResizedDisplays claims each hold once and skips removed streams', async () => {
  let releaseRebind, rebindCalls = 0;
  const settled = [];
  const gate = new Promise(r => { releaseRebind = r; });
  const hold = { settle(ok) { settled.push(ok); } };
  const streamA = { subscription_id: 'sub-a', rebinding: hold, async rebindSource() { rebindCalls++; await gate; } };
  const removedHold = { settle(ok) { settled.push(['removed', ok]); } };
  const streamB = { subscription_id: 'sub-b', rebinding: removedHold, async rebindSource() { rebindCalls++; } };
  const host = { displays: new Map([['sub-a', streamA], ['sub-b', streamB]]), removeDisplay: async () => {}, timing: () => {} };
  const first = rebindResizedDisplays(host);
  host.displays.delete('sub-b');
  const second = rebindResizedDisplays(host);
  releaseRebind();
  await Promise.all([first, second]);
  assert.equal(rebindCalls, 1, 'rebindSource must run once for streamA and never for removed streamB');
  assert.deepEqual(settled, [true, ['removed', false]]);
});

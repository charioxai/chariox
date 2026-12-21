// Row 1449: ChromeWindows watch() idempotent stop, readOmnibox() connection swap, and retire() listener snapshot guards.
import test from 'node:test';
import assert from 'node:assert/strict';
import { ChromeWindows, OMNIBOX_POPUP_URL } from './kernel-browser-chrome-window.mjs';

test('Row 1449: calling a stale watch() cleanup twice does not wipe a newer active watcher', async () => {
  const host = { generation: 1, browser: { connection: null }, timing() {}, stateSignal: { notify() {} } };
  const windows = new ChromeWindows(host);
  const stop1 = windows.watch(async () => [], 60_000);
  stop1();
  assert.equal(windows.watcher, null);

  // Start a second watcher, then call the stale stop1() a second time.
  const stop2 = windows.watch(async () => [], 60_000);
  const activeWatcher = windows.watcher;
  assert.ok(activeWatcher);
  stop1();
  assert.equal(windows.watcher, activeWatcher, 'stale watch cleanup called twice must not clear newer watcher');
  stop2();
  assert.equal(windows.watcher, null);
});

test('Row 1449: readOmnibox() drops cached omniboxSession when host.browser.connection changes', async () => {
  const sends1 = [];
  const sends2 = [];
  const conn1 = {
    async send(method, params, sessionId) {
      sends1.push([method, sessionId]);
      if (method === 'Target.getTargets') return { targetInfos: [{ type: 'browser_ui', url: OMNIBOX_POPUP_URL, targetId: 'omni-1' }] };
      if (method === 'Target.attachToTarget') return { sessionId: 'sess-1' };
      if (method === 'Runtime.evaluate') return { result: { value: JSON.stringify(['visible', 100, 50, 400, 120, 432, 148]) } };
      return {};
    },
  };
  const conn2 = {
    async send(method, params, sessionId) {
      sends2.push([method, sessionId]);
      if (method === 'Target.getTargets') return { targetInfos: [{ type: 'browser_ui', url: OMNIBOX_POPUP_URL, targetId: 'omni-2' }] };
      if (method === 'Target.attachToTarget') return { sessionId: 'sess-2' };
      if (method === 'Runtime.evaluate') {
        assert.equal(sessionId, 'sess-2', 'must attach fresh session on new connection instead of reusing sess-1');
        return { result: { value: JSON.stringify(['hidden', 0, 0, 0, 0, 0, 0]) } };
      }
      return {};
    },
  };
  const host = { generation: 1, browser: { connection: conn1 }, timing() {}, stateSignal: { notify() {} } };
  const windows = new ChromeWindows(host);

  const first = await windows.readOmnibox();
  assert.equal(first[0], 'visible');
  assert.equal(windows.omniboxSession, 'sess-1');

  // Browser reconnects with a brand-new CDP connection.
  host.browser.connection = conn2;
  const second = await windows.readOmnibox();
  assert.equal(second[0], 'hidden');
  assert.equal(windows.omniboxSession, 'sess-2');
  assert.ok(sends2.some(([m]) => m === 'Target.attachToTarget'), 'new connection attached a fresh omnibox session');
});

test('Row 1449: retire() snapshots listeners so adding a listener during retirement does not fire in the same retire pass', () => {
  const host = { generation: 1, browser: { connection: null }, timing() {}, stateSignal: { notify() {} } };
  const windows = new ChromeWindows(host);
  windows.bound = { tabbed: { window_generation: 1, chrome_window_id: 7, isCurrent: () => true } };
  const seen = [];
  windows.onRetire(ev => {
    seen.push(['first', ev.reason]);
    windows.onRetire(ev2 => seen.push(['late', ev2.reason]));
  });
  windows.retire('window_changed');
  assert.deepEqual(seen, [['first', 'window_changed']], 'listener added during retire() must not fire in the same pass');
});

// Row 1449: verify DisplayDocuments retires entries on Target.targetCrashed / Inspector.targetCrashed
// and wakes pending target(wait) immediately on navigation/retirement instead of sleeping 40 ms slices.
import test from 'node:test';
import assert from 'node:assert/strict';
import { DisplayDocuments } from './kernel-browser-display-document.mjs';

function makeBrowser() {
  const listeners = new Set();
  const connection = {
    isOpen: () => true,
    subscribe(fn) {
      listeners.add(fn);
      return () => { listeners.delete(fn); };
    },
    async send(method) {
      if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'f1', loaderId: 'doc-1' } } };
      return {};
    },
  };
  const browser = {
    resolvePageTarget: async () => ({ connection, sessionId: 'sess-1' }),
    currentPageFrame: () => ({ connection, sessionId: 'sess-1', frame: { id: 'f1', loaderId: 'doc-1' } }),
  };
  return {
    browser,
    listeners,
    emit: msg => { for (const fn of [...listeners]) fn(msg); },
  };
}

test('Row 1449: DisplayDocuments retires immediately on Target.targetCrashed and Inspector.targetCrashed', async () => {
  const docs = new DisplayDocuments();
  const h1 = makeBrowser();
  const tab1 = await docs.target(h1.browser, { tab_id: 't1', target_id: 'target-1' });
  assert.equal(docs.current(tab1), true);
  h1.emit({ method: 'Target.targetCrashed', params: { targetId: 'target-1', status: 'crashed' } });
  assert.equal(docs.current(tab1), false, 'Target.targetCrashed must retire display document');
  assert.equal(h1.listeners.size, 0, 'Target.targetCrashed must unsubscribe CDP listener');

  const h2 = makeBrowser();
  const tab2 = await docs.target(h2.browser, { tab_id: 't2', target_id: 'target-2' });
  assert.equal(docs.current(tab2), true);
  h2.emit({ method: 'Inspector.targetCrashed', sessionId: 'sess-1', params: {} });
  assert.equal(docs.current(tab2), false, 'Inspector.targetCrashed must retire display document');
  assert.equal(h2.listeners.size, 0, 'Inspector.targetCrashed must unsubscribe CDP listener');
});

test('Row 1449: DisplayDocuments.target(wait) wakes immediately on frameNavigated without waiting 40 ms poll', async () => {
  const docs = new DisplayDocuments();
  const h = makeBrowser();
  await docs.target(h.browser, { tab_id: 't1', target_id: 'target-1' });
  // Start a pending navigation.
  h.emit({ method: 'Page.frameStartedLoading', sessionId: 'sess-1', params: { frameId: 'f1' } });
  const start = Date.now();
  const waiting = docs.target(h.browser, { tab_id: 't1', target_id: 'target-1' }, 500);
  setTimeout(() => {
    h.emit({ method: 'Page.frameNavigated', sessionId: 'sess-1', params: { frame: { id: 'f1', loaderId: 'doc-2' } } });
  }, 5);
  const resolved = await waiting;
  const elapsed = Date.now() - start;
  assert.equal(resolved.document_id, 'doc-2');
  assert.ok(elapsed < 30, `target(wait) should wake immediately on frameNavigated instead of 40ms poll, took ${elapsed}ms`);
  docs.clear();
});

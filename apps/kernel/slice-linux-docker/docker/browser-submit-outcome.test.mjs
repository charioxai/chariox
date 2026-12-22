import assert from 'node:assert/strict';
import test from 'node:test';
import { awaitSubmitOutcome } from './browser-submit-outcome.mjs';

const clock = () => {
  let time = 0;
  return { now: () => time, sleep: async (ms) => { time += ms; } };
};

test('a document replaced after the submit reports where the page landed once it is loaded', async () => {
  const { now, sleep } = clock();
  let polls = 0, reads = 0;
  const outcome = await awaitSubmitOutcome({
    now, sleep, pageHandled: false,
    replaced: async () => ++polls > 3,
    page: async () => ({ url: 'https://site.test/home', title: 'Home', ready: ++reads > 2 }),
  });
  assert.deepEqual(outcome, { navigated: true, url: 'https://site.test/home', title: 'Home' });
  assert.ok(reads > 2, 'waits for the new document to load');
});

test('a page that handles the submit itself is reported after a short wait, not as a navigation', async () => {
  const { now, sleep } = clock();
  let waited = 0;
  const outcome = await awaitSubmitOutcome({
    now, sleep: async (ms) => { waited += ms; await sleep(ms); }, pageHandled: true,
    replaced: async () => false,
    page: async () => ({ url: 'https://site.test/app', title: 'App', ready: true }),
  });
  assert.deepEqual(outcome, { navigated: false, url: 'https://site.test/app', title: 'App' });
  assert.ok(waited <= 1100, `waited ${waited} ms`);
});

test('a native submit that never navigates is reported as not navigated after a bounded wait', async () => {
  const { now, sleep } = clock();
  let waited = 0;
  const outcome = await awaitSubmitOutcome({
    now, sleep: async (ms) => { waited += ms; await sleep(ms); }, pageHandled: false,
    replaced: async () => false,
    page: async () => ({ url: 'https://site.test/login', title: 'Login', ready: true }),
  });
  assert.equal(outcome.navigated, false);
  assert.ok(waited >= 8000 && waited <= 8100);
});

test('an unreadable page after the submit is an error, not a silent success', async () => {
  const { now, sleep } = clock();
  await assert.rejects(awaitSubmitOutcome({
    now, sleep, pageHandled: true,
    replaced: async () => false,
    page: async () => { throw new Error('gone'); },
  }), /page unavailable after submit/);
});

test('Row 1449: awaitSubmitOutcome honors AbortSignal across navigation and load waits without stalling', async () => {
  // 1) Pre-aborted signal rejects immediately without calling replaced() or page().
  const pre = new AbortController();
  pre.abort();
  const c = clock();
  let calls = 0;
  await assert.rejects(
    awaitSubmitOutcome({
      now: c.now,
      sleep: c.sleep,
      pageHandled: false,
      signal: pre.signal,
      replaced: async () => { calls++; return false; },
      page: async () => { calls++; return { url: 'https://site.test', title: '', ready: true }; },
    }),
    err => err?.code === 'browser_action_cancelled',
  );
  assert.equal(calls, 0);

  // 2) Mid-wait abort during 8000 ms navigation wait wakes immediately.
  const navAc = new AbortController();
  setTimeout(() => navAc.abort(), 25);
  const t0 = performance.now();
  await assert.rejects(
    awaitSubmitOutcome({
      pageHandled: false,
      signal: navAc.signal,
      replaced: async () => false,
      page: async () => ({ url: 'https://site.test', title: '', ready: true }),
    }),
    err => err?.code === 'browser_action_cancelled',
  );
  const navElapsed = performance.now() - t0;
  assert.ok(navElapsed < 300, `expected navigation wait to abort promptly, took ${navElapsed.toFixed(1)}ms`);

  // 3) Mid-wait abort during 5000 ms load wait wakes immediately.
  const loadAc = new AbortController();
  setTimeout(() => loadAc.abort(), 25);
  const t1 = performance.now();
  await assert.rejects(
    awaitSubmitOutcome({
      pageHandled: false,
      signal: loadAc.signal,
      replaced: async () => true,
      page: async () => ({ url: 'https://site.test/next', title: '', ready: false }),
    }),
    err => err?.code === 'browser_action_cancelled',
  );
  const loadElapsed = performance.now() - t1;
  assert.ok(loadElapsed < 300, `expected load wait to abort promptly, took ${loadElapsed.toFixed(1)}ms`);
});

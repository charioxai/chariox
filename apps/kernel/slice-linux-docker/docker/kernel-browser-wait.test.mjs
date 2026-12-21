// Row 1449: verify waitForPage reads live host.protection on every poll iteration
// (no stale secret oracle after a mid-wait Vault fill or unknown protection policy)
// and aborts its inter-poll sleep immediately when cancelled.
import test from 'node:test';
import assert from 'node:assert/strict';
import { waitForPage } from './kernel-browser-wait.mjs';

function makeHost({ snapshots = [], urls = [] } = {}) {
  let snapIndex = 0;
  let urlIndex = 0;
  const host = {
    protection: { values: [], targets: [], unknown: false },
    browser: {
      connection: {
        async send(method) {
          if (method === 'Target.getTargetInfo') {
            const url = urls[Math.min(urlIndex++, urls.length - 1)] ?? 'https://example.test/';
            return { targetInfo: { url } };
          }
          return {};
        },
      },
      async snapshot() {
        const next = snapshots[Math.min(snapIndex++, snapshots.length - 1)];
        return typeof next === 'function' ? next() : (next ?? { accessibility_nodes: [], dom_nodes: [] });
      },
    },
    async displayTarget() {
      return { tab_id: 'tab-1', target_id: 'target-1', document_id: 'doc-1', url: 'https://example.test/' };
    },
    tabState() {
      return { generation: 1, tabs: [{ tab_id: 'tab-1', document_id: 'doc-1' }] };
    },
    observe(result) {
      return result;
    },
  };
  return host;
}

test('Row 1449: waitForPage applies host.protection updates that arrive mid-wait instead of using a stale snapshot', async () => {
  const host = makeHost({
    snapshots: [
      () => ({ accessibility_nodes: [], dom_nodes: [{ node_ref: 'backend:1', text: 'loading...' }] }),
      () => {
        // Simulate a Vault fill updating host.protection while waitForPage is running.
        host.protection = { values: ['VAULT-LIVE-SECRET-99'], targets: [], unknown: false };
        return { accessibility_nodes: [], dom_nodes: [{ node_ref: 'backend:2', text: 'token=VAULT-LIVE-SECRET-99' }] };
      },
    ],
  });
  const result = await waitForPage(host, { tab_id: 'tab-1', generation: 1, text: 'VAULT-LIVE-SECRET-99', timeout_ms: 550 }, 'agent:test');
  assert.equal(result.matched, false, 'mid-wait Vault protection update must redact text before waitForPage matches');
});

test('Row 1449: waitForPage refuses immediately if host.protection.unknown becomes true mid-wait', async () => {
  const host = makeHost({
    urls: ['https://example.test/step1', 'https://example.test/step2'],
  });
  let calls = 0;
  const origDisplayTarget = host.displayTarget;
  host.displayTarget = async (...args) => {
    calls += 1;
    if (calls === 2) host.protection = { values: [], targets: [], unknown: true };
    return origDisplayTarget(...args);
  };
  await assert.rejects(
    waitForPage(host, { tab_id: 'tab-1', generation: 1, url_contains: 'step2', timeout_ms: 500 }, 'agent:test'),
    /observation registry unavailable/,
  );
});

test('Row 1449: aborting signal cancels waitForPage sleep immediately with browser_action_cancelled', async () => {
  const host = makeHost({
    snapshots: [{ accessibility_nodes: [], dom_nodes: [{ node_ref: 'backend:1', text: 'still waiting' }] }],
  });
  const ac = new AbortController();
  const started = performance.now();
  setTimeout(() => ac.abort(), 30);
  await assert.rejects(
    waitForPage(host, { tab_id: 'tab-1', generation: 1, text: 'never-appears', timeout_ms: 5000 }, 'agent:test', ac.signal),
    { code: 'browser_action_cancelled' },
  );
  const elapsed = performance.now() - started;
  assert.ok(elapsed < 200, `expected immediate cancel during 400ms poll sleep, got ${Math.round(elapsed)}ms`);
});

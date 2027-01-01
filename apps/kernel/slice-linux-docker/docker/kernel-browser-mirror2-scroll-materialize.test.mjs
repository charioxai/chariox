// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3122: live scroll-triggered DOM deltas must not stall behind repeated
// activeFontKeys / nearImages / Page.getResourceTree probes of unfetched waiting resources.
import assert from 'node:assert/strict';
import test from 'node:test';
import { Mirror2 } from './kernel-browser-mirror2.mjs';
import { BrowserResponseBodies } from './browser-controller-response-bodies.mjs';

function makeHarness() {
  const calls = [];
  const responseBodies = new BrowserResponseBodies();
  const world = {
    sessionId: 'sess-1',
    ref: 'globalThis.__m2',
    frame: { id: 'f1', loaderId: 'doc-1', url: 'https://www.docker.com/' },
    connection: {
      isOpen: () => true,
      async send(method, params) {
        calls.push({ method, params });
        if (method === 'Page.getResourceTree') {
          return { frameTree: { frame: { id: 'f1', loaderId: 'doc-1', url: 'https://www.docker.com/' }, resources: [] } };
        }
        if (method === 'Runtime.evaluate') {
          const expr = String(params?.expression ?? '');
          if (expr.includes('.activeFontKeys(')) return { result: { value: { active: [] } } };
          if (expr.includes('.nearImages(')) return { result: { value: { all: ['r2'], near: [['r2', 100, 100, 10000]], hidden: [] } } };
          if (expr.includes('.loaded(')) return { result: { value: [] } };
          if (expr.includes('.textCodePoints(')) return { result: { value: 'abc' } };
          return { result: { value: null } };
        }
        if (method === 'Network.getResponseBody') {
          return { body: Buffer.from('<svg xmlns="http://www.w3.org/2000/svg"></svg>').toString('base64'), base64Encoded: true };
        }
        return {};
      },
    },
  };
  const host = {
    generation: 1,
    protection: { unknown: false, values: [], targets: [] },
    browser: { responseBodies, documentIdsByTarget: new Map([['tgt-1', 'doc-1']]) },
    tabs: new Map([['tab-1', { tab_id: 'tab-1', target_id: 'tgt-1', document_id: 'doc-1', url: 'https://www.docker.com/' }]]),
    pageSize: () => ({ width: 1298, height: 634 }),
    scales: new Map([['tab-1', 1]]),
  };
  const mirror = new Mirror2({ host, streams: new Map() });
  const stream = {
    id: 'm2-1',
    tab_id: 'tab-1',
    document_id: 'doc-1',
    issued: 10,
    loadedCount: 5,
    movedAt: Date.now(),
    scrollInputAt: Date.now(),
    scrollToInFlight: 0,
    scrollTilesPending: true,
    tilesAt: 0,
    tileKeys: 'n99',
    frameSlots: new Map(),
    resources: new Map([
      ['r1', { key: 'r1', kind: 'font', url: 'https://www.docker.com/unused.woff2', state: 'waiting', triedAt: 4, tries: 1, sent: false }],
      ['r2', { key: 'r2', kind: 'image', url: 'https://www.docker.com/unused.svg', state: 'waiting', triedAt: 4, tries: 1, sent: false }],
    ]),
  };
  return { mirror, stream, world, responseBodies, calls };
}

test('row 3122: fastOnly materialize skips unfetched waiting probes while shipping settled waiting resources immediately', async () => {
  const { mirror, stream, world, responseBodies, calls } = makeHarness();

  // During active scrolling with live DOM ops, fastOnly must not probe unfetched waiting resources.
  const out = await mirror.materialize(world, stream, null, 6, false, { fastOnly: true });
  assert.deepEqual(out, []);
  assert.equal(calls.length, 0, `expected zero CDP probes for unfetched waiting entries, got ${calls.map(c => c.method).join(',')}`);

  // Once a waiting resource actually settles in BrowserResponseBodies, fastOnly ships it immediately without Page.getResourceTree.
  responseBodies.observe({ sessionId: 'sess-1', method: 'Network.requestWillBeSent', params: { requestId: 'req-1', frameId: 'f1', loaderId: 'doc-1', request: { url: 'https://www.docker.com/unused.svg', method: 'GET' } } });
  responseBodies.observe({ sessionId: 'sess-1', method: 'Network.responseReceived', params: { requestId: 'req-1', frameId: 'f1', loaderId: 'doc-1', type: 'Image', response: { url: 'https://www.docker.com/unused.svg', status: 200 } } });
  responseBodies.observe({ sessionId: 'sess-1', method: 'Network.loadingFinished', params: { requestId: 'req-1' } });
  const settledOut = await mirror.materialize(world, stream, null, 7, false, { fastOnly: true });
  assert.equal(settledOut.length, 1);
  assert.equal(settledOut[0].key, 'r2');
  assert.equal(calls.filter(c => c.method === 'Page.getResourceTree').length, 0, 'settled resource must not call Page.getResourceTree');
});

test('row 3122: full materialize shares pageSources across passes (at most one Page.getResourceTree per credit)', async () => {
  const { mirror, stream, world, calls } = makeHarness();
  stream.resources.set('r3', { key: 'r3', kind: 'font', url: 'https://www.docker.com/unused-2.woff2', state: 'waiting', triedAt: 4, tries: 1, sent: false });
  // Full (settled) materialize runs both font and image passes; Page.getResourceTree must run at most once.
  const out = await mirror.materialize(world, stream, null, 8, false);
  assert.deepEqual(out, []);
  const treeCalls = calls.filter(c => c.method === 'Page.getResourceTree').length;
  assert.equal(treeCalls, 1, `expected shared pageSources to call Page.getResourceTree once across font+image passes, got ${treeCalls}`);
});

test('row 3122: scrolling() tracks active scrollInputAt, scrollToInFlight, and movedAt settle window', () => {
  const { mirror, stream } = makeHarness();
  stream.movedAt = Date.now() - 500;
  stream.scrollInputAt = Date.now();
  assert.equal(mirror.scrolling(stream), true);

  stream.scrollInputAt = Date.now() - 500;
  stream.scrollToInFlight = 1;
  assert.equal(mirror.scrolling(stream), true);

  stream.scrollToInFlight = 0;
  assert.equal(mirror.scrolling(stream), false);
});

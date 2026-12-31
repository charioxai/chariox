// Step D: BrowserResponseBodies must wake Mirror2 streams parked in waitDrain()
// as soon as a waiting/in-flight resource finishes loading (Network.loadingFinished),
// instead of sleeping up to 500 ms until the long-poll timer expires.
import assert from 'node:assert/strict';
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test';
import { BrowserResponseBodies } from './browser-controller-response-bodies.mjs';
import { Mirror2 } from './kernel-browser-mirror2.mjs';

const PNG_1X1 = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+X2ioAAAAASUVORK5CYII=',
  'base64',
);

function makeHarness(bgUrl) {
  const responseBodies = new BrowserResponseBodies();
  const wakes = [];
  let waitResolver = null;
  let waitTimer = null;
  let drainCalls = 0;

  const emptyDelta = {
    ops: [],
    sheets: [],
    resources: [],
    changed: [],
    scroll: [0, 0],
    focused: null,
    focus_visible: false,
    selection: null,
    fragment: null,
    snapshot_complete: true,
    snapshot_viewport_complete: true,
    font_failures: [],
    opaque: false,
    loaded: 0,
  };

  const connection = {
    isOpen: () => true,
    subscribe: () => {},
    async send(method, params) {
      if (method === 'Network.getResponseBody') {
        return { body: PNG_1X1.toString('base64'), base64Encoded: true };
      }
      if (method === 'Runtime.evaluate') {
        const expr = params.expression || '';
        if (expr.includes('.waitDrain(')) {
          const m = /\.waitDrain\((\d+)/.exec(expr);
          const ms = m ? Number(m[1]) : 500;
          return await new Promise(resolve => {
            waitResolver = () => {
              clearTimeout(waitTimer);
              waitTimer = null;
              waitResolver = null;
              resolve({ result: { value: { ...emptyDelta } } });
            };
            waitTimer = setTimeout(waitResolver, ms);
          });
        }
        if (expr.includes('.wake()')) {
          wakes.push(Date.now());
          if (waitResolver) waitResolver();
          return { result: { value: true } };
        }
        if (expr.includes('.drain(')) {
          drainCalls++;
          return { result: { value: expr.startsWith('JSON.stringify(') ? JSON.stringify(emptyDelta) : { ...emptyDelta } } };
        }
        if (expr.includes('.nearImages(')) {
          return { result: { value: { near: [['r1', 320, 200, 64000]], hidden: [], all: [] } } };
        }
        if (expr.includes('.loadedCount()')) {
          return { result: { value: 0 } };
        }
        if (expr.includes('.loaded()')) {
          return { result: { value: [] } };
        }
        if (expr.includes('.activeFontKeys()')) {
          return { result: { value: { active: [] } } };
        }
        return { result: { value: true } };
      }
      if (method === 'Page.getFrameTree') {
        return { frameTree: { frame: { id: 'F1', loaderId: 'D1', url: 'https://example.test/' }, childFrames: [] } };
      }
      if (method === 'Page.getResourceTree') {
        return { frameTree: { frame: { id: 'F1', loaderId: 'D1', url: 'https://example.test/' }, resources: [] } };
      }
      if (method === 'DOMDebugger.getEventListeners') {
        return { listeners: [] };
      }
      return { result: { objectId: 'obj-1', value: true } };
    },
  };

  const tab = { tab_id: 'tab-1', target_id: 'T1', document_id: 'D1', url: 'https://example.test/' };
  const world = {
    connection,
    sessionId: 'S1',
    contextId: 1,
    ref: 'globalThis.__charioxMirror2.get("sub-1")',
    frame: { id: 'F1', loaderId: 'D1', url: 'https://example.test/' },
    documentId: 'D1',
    cssFailed: false,
  };
  const streams = new Map();
  const host = {
    generation: 1,
    protection: { unknown: false, values: [], targets: [] },
    tabs: new Map([[tab.tab_id, tab]]),
    scales: new Map([[tab.tab_id, 1]]),
    pageSize: () => ({ width: 1298, height: 634 }),
    displayTarget: async () => tab,
    timing: (label) => { if (String(label).includes('fallback')) console.error('TEST_TIMING:', label); },
    browser: {
      connection,
      responseBodies,
      documentIdsByTarget: new Map([['T1', 'D1']]),
      sessionsByTarget: new Map([['T1', 'S1']]),
    },
  };
  const service = {
    host,
    streams,
    require(subId) {
      const s = streams.get(subId);
      if (!s) throw new Error('missing stream');
      return s;
    },
  };
  const mirror = new Mirror2(service);
  const stream = {
    id: 'sub-1',
    tab_id: tab.tab_id,
    wire: 2,
    audience: 'owner',
    disposed: false,
    issued: 1,
    acked: 1,
    resetAt: 1,
    bulkSeq: 0,
    document_id: 'D1',
    policy: host.protection,
    layoutKey: '1298x634#0',
    world,
    chain: Promise.resolve(),
    resources: new Map([
      ['r1', { key: 'r1', kind: 'image', url: bgUrl, state: 'new', tries: 0, sent: false }],
    ]),
    attrSequence: new Map(),
    clickSequence: new Map(),
    ownScrolls: new Map(),
    ownRootTarget: null,
    reconciledScrolls: new Map(),
    frames: new Map(),
    frameSlots: new Map(),
    frameSlot: 0,
    tilesAt: 0,
    tileKeys: '',
    hasOpaque: false,
    scrollTilesPending: false,
    fallback: null,
    movedAt: 0,
    scrollInputAt: 0,
    inputAt: 0,
    wheelAt: Date.now(),
    pageScroll: '[0,0]',
    sentScroll: [0, 0],
    loadedCount: 0,
    wheelNodes: new Set(),
    sentWheelNodes: new Set(),
    wheelEligible: new Set(),
    header: {
      snapshot_complete: 'true',
      font_failures: '[]',
      scroll: '[0,0]',
      focused: 'null',
      focus_visible: 'false',
      selection: 'null',
      fragment: 'null',
      page_wheel: 'false',
      media_playing: 'false',
    },
  };
  streams.set(stream.id, stream);

  return { mirror, stream, responseBodies, host, tab, world, wakes, getDrainCalls: () => drainCalls };
}

test('Network.loadingFinished wakes parked waitDrain immediately for a waiting CSS/in-flight image', async () => {
  const bgUrl = 'https://example.test/media/css-bg-250.png';
  const { mirror, responseBodies, wakes } = makeHarness(bgUrl);

  // Image request is already in flight when mirror_next runs materialize() -> marks entry waiting (pendingUntil > 0) and parks in waitDrain(500).
  responseBodies.observe({
    sessionId: 'S1',
    method: 'Network.requestWillBeSent',
    params: { requestId: 'req-bg', frameId: 'F1', loaderId: 'D1', type: 'Image', request: { url: bgUrl, method: 'GET' } },
  });
  responseBodies.observe({
    sessionId: 'S1',
    method: 'Network.responseReceived',
    params: { requestId: 'req-bg', frameId: 'F1', loaderId: 'D1', type: 'Image', response: { url: bgUrl, status: 200, mimeType: 'image/png' } },
  });

  const nextPromise = mirror.next(
    mirror.service.streams.get('sub-1'),
    { subscription_id: 'sub-1', generation: 1, after_sequence: 1, wait_ms: 2000 },
    'scope-1',
  );

  // Wait 40 ms so mirror_next has checked sourceBody() -> waiting and parked inside waitDrain(500).
  await new Promise(r => setTimeout(r, 40));

  // Unrelated XHR completion must NOT wake the parked stream.
  const wakesBeforeUnrelated = wakes.length;
  responseBodies.observe({
    sessionId: 'S1',
    method: 'Network.requestWillBeSent',
    params: { requestId: 'req-xhr', frameId: 'F1', loaderId: 'D1', type: 'XHR', request: { url: 'https://example.test/api/ping', method: 'GET' } },
  });
  responseBodies.observe({
    sessionId: 'S1',
    method: 'Network.loadingFinished',
    params: { requestId: 'req-xhr' },
  });
  assert.equal(wakes.length, wakesBeforeUnrelated, 'unrelated XHR completion must not wake parked mirror stream');

  // Now the waiting image finishes in Chromium: Mirror2 must wake and deliver the resource well before the 500 ms waitDrain timer!
  const finishedAt = Date.now();
  responseBodies.observe({
    sessionId: 'S1',
    method: 'Network.loadingFinished',
    params: { requestId: 'req-bg' },
  });

  const packet = await nextPromise;
  const wakeLatencyMs = Date.now() - finishedAt;
  assert.equal(packet.resources?.length, 1, `expected waiting image resource to be delivered, got packet=${JSON.stringify(packet)}`);
  assert.equal(packet.resources[0].key, 'r1');
  assert.ok(wakeLatencyMs < 150, `expected immediate wake after Network.loadingFinished (<150 ms), got ${wakeLatencyMs} ms (slept in waitDrain)`);
});

test('URL with fragment wakes on unhashed Network.loadingFinished and child frame session wakes parent stream', async () => {
  const fragUrl = 'https://example.test/media/icons.png#hero';
  const { mirror, stream, responseBodies } = makeHarness(fragUrl);
  // Register resource in child frame slot 1 on a separate session S2.
  stream.frameSlots.set(1, { child: { sessionId: 'S2' } });
  stream.resources.set('r1', { key: 'r1', kind: 'image', url: fragUrl, state: 'new', tries: 0, sent: false });

  responseBodies.observe({
    sessionId: 'S1',
    method: 'Network.requestWillBeSent',
    params: { requestId: 'req-frag', frameId: 'F1', loaderId: 'D1', type: 'Image', request: { url: 'https://example.test/media/icons.png', method: 'GET' } },
  });
  responseBodies.observe({
    sessionId: 'S1',
    method: 'Network.responseReceived',
    params: { requestId: 'req-frag', frameId: 'F1', loaderId: 'D1', type: 'Image', response: { url: 'https://example.test/media/icons.png', status: 200, mimeType: 'image/png' } },
  });

  const nextPromise = mirror.next(
    stream,
    { subscription_id: 'sub-1', generation: 1, after_sequence: 1, wait_ms: 2000 },
    'scope-1',
  );
  await new Promise(r => setTimeout(r, 40));

  const finishedAt = Date.now();
  responseBodies.observe({
    sessionId: 'S1',
    method: 'Network.loadingFinished',
    params: { requestId: 'req-frag' },
  });
  const packet = await nextPromise;
  const wakeLatencyMs = Date.now() - finishedAt;
  assert.equal(packet.resources?.length, 1);
  assert.ok(wakeLatencyMs < 150, `expected immediate wake for fragmented URL (<150 ms), got ${wakeLatencyMs} ms`);
});

test('Network.loadingFinished arriving during materialize() retries immediately without parking in waitDrain', async () => {
  const bgUrl = 'https://example.test/media/race-mid-materialize.png';
  const { mirror, stream, responseBodies } = makeHarness(bgUrl);

  responseBodies.observe({
    sessionId: 'S1',
    method: 'Network.requestWillBeSent',
    params: { requestId: 'req-race', frameId: 'F1', loaderId: 'D1', type: 'Image', request: { url: bgUrl, method: 'GET' } },
  });
  responseBodies.observe({
    sessionId: 'S1',
    method: 'Network.responseReceived',
    params: { requestId: 'req-race', frameId: 'F1', loaderId: 'D1', type: 'Image', response: { url: bgUrl, status: 200, mimeType: 'image/png' } },
  });

  // Intercept the second materialize() call (inside the long-poll loop right before waitDrain) and settle
  // the response while it is in flight, before waitDrain() is ever entered.
  const origMaterialize = mirror.materialize.bind(mirror);
  let calls = 0;
  mirror.materialize = async (...args) => {
    calls++;
    const out = await origMaterialize(...args);
    if (calls === 2 && out.length === 0) {
      responseBodies.observe({
        sessionId: 'S1',
        method: 'Network.loadingFinished',
        params: { requestId: 'req-race' },
      });
    }
    return out;
  };

  const startedAt = Date.now();
  const packet = await mirror.next(
    stream,
    { subscription_id: 'sub-1', generation: 1, after_sequence: 1, wait_ms: 2000 },
    'scope-1',
  );
  const elapsedMs = Date.now() - startedAt;
  assert.equal(packet.resources?.length, 1);
  assert.ok(elapsedMs < 150, `expected immediate retry without entering waitDrain(500), got ${elapsedMs} ms`);
});

test('burst of many small matching responses coalesces wakes to at most one per frame (~16 ms) and clears on dispose', async () => {
  const { mirror, stream, responseBodies } = makeHarness('https://example.test/media/burst-0.png');
  for (let i = 0; i < 20; i++) {
    const url = `https://example.test/media/burst-${i}.png`;
    stream.resources.set(`r${i}`, { key: `r${i}`, url, kind: 'img', state: 'waiting', triedAt: 1, pendingUntil: Date.now() + 4000 });
    responseBodies.observe({
      sessionId: 'S1',
      method: 'Network.requestWillBeSent',
      params: { requestId: `req-burst-${i}`, frameId: 'F1', loaderId: 'D1', type: 'Image', request: { url, method: 'GET' } },
    });
    responseBodies.observe({
      sessionId: 'S1',
      method: 'Network.responseReceived',
      params: { requestId: `req-burst-${i}`, frameId: 'F1', loaderId: 'D1', type: 'Image', response: { url, status: 200, mimeType: 'image/png' } },
    });
  }

  let wakeCalls = 0;
  mirror.wake = () => { wakeCalls++; };

  // Fire 20 matching Network.loadingFinished events back-to-back in <1 ms (busy page burst).
  for (let i = 0; i < 20; i++) {
    responseBodies.observe({
      sessionId: 'S1',
      method: 'Network.loadingFinished',
      params: { requestId: `req-burst-${i}` },
    });
  }
  assert.equal(wakeCalls, 1, 'burst within one frame must trigger only 1 immediate wake');

  // After one drawing interval (~16 ms), at most 1 trailing coalesced wake fires (2 total, never 20).
  await new Promise(r => setTimeout(r, 35));
  assert.equal(wakeCalls, 2, 'burst must coalesce trailing 19 responses into a single frame wake');

  // Verify dispose() cancels a pending trailing wake timer cleanly.
  responseBodies.observe({
    sessionId: 'S1',
    method: 'Network.requestWillBeSent',
    params: { requestId: 'req-d1', frameId: 'F1', loaderId: 'D1', type: 'Image', request: { url: 'https://example.test/media/burst-0.png', method: 'GET' } },
  });
  responseBodies.observe({
    sessionId: 'S1',
    method: 'Network.responseReceived',
    params: { requestId: 'req-d1', frameId: 'F1', loaderId: 'D1', type: 'Image', response: { url: 'https://example.test/media/burst-0.png', status: 200, mimeType: 'image/png' } },
  });
  responseBodies.observe({
    sessionId: 'S1',
    method: 'Network.loadingFinished',
    params: { requestId: 'req-d1' },
  });
  assert.equal(wakeCalls, 3);
  responseBodies.observe({
    sessionId: 'S1',
    method: 'Network.requestWillBeSent',
    params: { requestId: 'req-d2', frameId: 'F1', loaderId: 'D1', type: 'Image', request: { url: 'https://example.test/media/burst-1.png', method: 'GET' } },
  });
  responseBodies.observe({
    sessionId: 'S1',
    method: 'Network.responseReceived',
    params: { requestId: 'req-d2', frameId: 'F1', loaderId: 'D1', type: 'Image', response: { url: 'https://example.test/media/burst-1.png', status: 200, mimeType: 'image/png' } },
  });
  responseBodies.observe({
    sessionId: 'S1',
    method: 'Network.loadingFinished',
    params: { requestId: 'req-d2' },
  });
  mirror.dispose(stream);
  await new Promise(r => setTimeout(r, 35));
  assert.equal(wakeCalls, 3, 'dispose() must cancel pending coalesced wake timer');
});

test('closed, navigated, hidden, frozen, or leaving pages never wake on settled responses (including pending 16 ms timer)', async () => {
  const url = 'https://example.test/media/guard.png';
  const { mirror, stream, responseBodies, host, tab, world } = makeHarness(url);
  let wakeCalls = 0;
  mirror.wake = () => { wakeCalls++; };

  const emitFinish = (reqId, { sessionId = 'S1', frameId = 'F1', loaderId = 'D1', targetUrl = url } = {}) => {
    responseBodies.observe({
      sessionId, method: 'Network.requestWillBeSent',
      params: { requestId: reqId, frameId, loaderId, type: 'Image', request: { url: targetUrl, method: 'GET' } },
    });
    responseBodies.observe({
      sessionId, method: 'Network.responseReceived',
      params: { requestId: reqId, frameId, loaderId, type: 'Image', response: { url: targetUrl, status: 200, mimeType: 'image/png' } },
    });
    responseBodies.observe({ sessionId, method: 'Network.loadingFinished', params: { requestId: reqId } });
  };

  // (a) Wrong loaderId (stale D1 event after navigation to D2, or D2 event on D1 world) must not wake.
  emitFinish('req-stale-loader', { loaderId: 'D_OLD' });
  assert.equal(wakeCalls, 0, 'mismatched loaderId must not wake');

  // (b) Document already moved in documentIdsByTarget must not wake old world.
  host.browser.documentIdsByTarget.set('T1', 'D2');
  emitFinish('req-navigated', { loaderId: 'D1' });
  assert.equal(wakeCalls, 0, 'navigated document must not wake stale world');
  host.browser.documentIdsByTarget.set('T1', 'D1');

  // (c) Hidden tab (stream.hiddenAt) must not wake.
  stream.hiddenAt = Date.now();
  emitFinish('req-hidden');
  assert.equal(wakeCalls, 0, 'hidden stream must not wake');
  stream.hiddenAt = undefined;

  // (d) Frozen / freezing target (Row 1484) must not wake.
  host.frozenTargets = new Set(['T1']);
  emitFinish('req-frozen');
  assert.equal(wakeCalls, 0, 'frozen target must not wake');
  host.frozenTargets.clear();
  host.freezingTargets = new Set(['T1']);
  emitFinish('req-freezing');
  assert.equal(wakeCalls, 0, 'freezing target must not wake');
  host.freezingTargets.clear();

  // (e) Closed tab removed from host.tabs must not wake.
  host.tabs.delete(tab.tab_id);
  emitFinish('req-closed');
  assert.equal(wakeCalls, 0, 'closed tab must not wake');
  host.tabs.set(tab.tab_id, tab);

  // (f) Pending 16 ms coalesced timer armed on D1 must not fire if tab navigates to D2 or closes before 16 ms.
  emitFinish('req-arm-1');
  assert.equal(wakeCalls, 1, 'live document wakes immediately once');
  emitFinish('req-arm-2'); // arms 16 ms trailing timer on D1
  host.browser.documentIdsByTarget.set('T1', 'D2');
  await new Promise(r => setTimeout(r, 35));
  assert.equal(wakeCalls, 1, 'pending 16 ms timer must not wake after navigation');
  host.browser.documentIdsByTarget.set('T1', 'D1');
  world.connection.isOpen = () => false;
  emitFinish('req-closed-conn');
  assert.equal(wakeCalls, 1, 'closed CDP connection must not wake');
});

test('unrelated traffic settling during materialize() does not spin without parking', async () => {
  const bgUrl = 'https://example.test/media/my-image.png';
  const { mirror, stream, responseBodies } = makeHarness(bgUrl);

  // Intercept materialize() and settle an UNRELATED request (another URL / tab) while materialize() runs.
  let materializeCalls = 0;
  let waitDrainCalls = 0;
  const origEval = mirror.evaluate.bind(mirror);
  mirror.evaluate = async (w, expr) => {
    if (expr.includes('waitDrain')) {
      waitDrainCalls++;
      return { ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0, loaded: 1 };
    }
    return origEval(w, expr);
  };
  let seq = 0;
  const origMat = mirror.materialize.bind(mirror);
  mirror.materialize = async (...args) => {
    materializeCalls++;
    const out = await origMat(...args);
    if (out.length === 0 && seq < 5) {
      seq++;
      const reqId = `req-other-${seq}`;
      responseBodies.observe({
        sessionId: 'S_OTHER', method: 'Network.requestWillBeSent',
        params: { requestId: reqId, frameId: 'F_OTHER', loaderId: 'D_OTHER', type: 'Fetch', request: { url: `https://analytics.test/${seq}`, method: 'GET' } },
      });
      responseBodies.observe({
        sessionId: 'S_OTHER', method: 'Network.responseReceived',
        params: { requestId: reqId, frameId: 'F_OTHER', loaderId: 'D_OTHER', type: 'Fetch', response: { url: `https://analytics.test/${seq}`, status: 200, mimeType: 'application/json' } },
      });
      responseBodies.observe({ sessionId: 'S_OTHER', method: 'Network.loadingFinished', params: { requestId: reqId } });
    }
    return out;
  };

  await mirror.next(stream, { subscription_id: 'sub-1', generation: 1, after_sequence: 1, wait_ms: 30 }, 'scope-1');
  assert.ok(waitDrainCalls >= 1, 'unrelated traffic must not prevent parking in waitDrain');
  assert.ok(materializeCalls <= 4, `unrelated traffic must not spin materialize(), got ${materializeCalls} calls`);
});

test('inputBurst and regionWaiting > 0 suppress response wakes and post-waitDrain materialization', async () => {
  const bgUrl = 'https://example.test/media/scroll-priority.png';
  const { mirror, stream, responseBodies } = makeHarness(bgUrl);
  let wakeCalls = 0;
  mirror.wake = () => { wakeCalls++; };

  const emitFinish = (reqId) => {
    responseBodies.observe({
      sessionId: 'S1', method: 'Network.requestWillBeSent',
      params: { requestId: reqId, frameId: 'F1', loaderId: 'D1', type: 'Image', request: { url: bgUrl, method: 'GET' } },
    });
    responseBodies.observe({
      sessionId: 'S1', method: 'Network.responseReceived',
      params: { requestId: reqId, frameId: 'F1', loaderId: 'D1', type: 'Image', response: { url: bgUrl, status: 200, mimeType: 'image/png' } },
    });
    responseBodies.observe({ sessionId: 'S1', method: 'Network.loadingFinished', params: { requestId: reqId } });
  };

  // During inputBurst, response settlement must not wake.
  stream.inputAt = Date.now();
  emitFinish('req-burst');
  assert.equal(wakeCalls, 0, 'inputBurst must suppress response wake');

  // Even if waitDrain returns empty during inputBurst, post-waitDrain must not materialize resources.
  let postDrainMat = 0;
  const origMat = mirror.materialize.bind(mirror);
  mirror.materialize = async (...args) => { postDrainMat++; return origMat(...args); };
  await mirror.next(stream, { subscription_id: 'sub-1', generation: 1, after_sequence: 1, wait_ms: 40 }, 'scope-1');
  assert.equal(postDrainMat, 0, 'inputBurst must suppress post-waitDrain materialization');

  // With regionWaiting > 0, response settlement must not wake.
  stream.inputAt = 0;
  stream.regionWaiting = 1;
  emitFinish('req-region');
  assert.equal(wakeCalls, 0, 'regionWaiting > 0 must suppress response wake');
});

test('same-session same-origin child iframe wakes on matching child loaderId and ignores stale child loaderId', async () => {
  const childImgUrl = 'https://example.test/iframe/hero.png';
  const { mirror, stream, responseBodies } = makeHarness(childImgUrl);
  // Seed main frame + same-session same-origin child frame (F_CHILD, loader D_CHILD) into BrowserResponseBodies.
  responseBodies.observe({
    sessionId: 'S1', method: 'Page.frameNavigated',
    params: { frame: { id: 'F1', loaderId: 'D1', url: 'https://example.test/', securityOrigin: 'https://example.test' } },
  });
  responseBodies.observe({
    sessionId: 'S1', method: 'Page.frameNavigated',
    params: { frame: { id: 'F_CHILD', parentId: 'F1', loaderId: 'D_CHILD', url: 'https://example.test/sub', securityOrigin: 'https://example.test' } },
  });

  let wakeCalls = 0;
  mirror.wake = () => { wakeCalls++; };

  // Stale child loaderId (from before child iframe navigated) must NOT wake or throw.
  responseBodies.observe({
    sessionId: 'S1', method: 'Network.requestWillBeSent',
    params: { requestId: 'req-child-stale', frameId: 'F_CHILD', loaderId: 'D_CHILD_OLD', type: 'Image', request: { url: childImgUrl, method: 'GET' } },
  });
  responseBodies.observe({
    sessionId: 'S1', method: 'Network.responseReceived',
    params: { requestId: 'req-child-stale', frameId: 'F_CHILD', loaderId: 'D_CHILD_OLD', type: 'Image', response: { url: childImgUrl, status: 200, mimeType: 'image/png' } },
  });
  responseBodies.observe({ sessionId: 'S1', method: 'Network.loadingFinished', params: { requestId: 'req-child-stale' } });
  assert.equal(wakeCalls, 0, 'stale child iframe loaderId must not wake');

  // Current child loaderId (D_CHILD) on the same session must wake cleanly.
  responseBodies.observe({
    sessionId: 'S1', method: 'Network.requestWillBeSent',
    params: { requestId: 'req-child-live', frameId: 'F_CHILD', loaderId: 'D_CHILD', type: 'Image', request: { url: childImgUrl, method: 'GET' } },
  });
  responseBodies.observe({
    sessionId: 'S1', method: 'Network.responseReceived',
    params: { requestId: 'req-child-live', frameId: 'F_CHILD', loaderId: 'D_CHILD', type: 'Image', response: { url: childImgUrl, status: 200, mimeType: 'image/png' } },
  });
  responseBodies.observe({ sessionId: 'S1', method: 'Network.loadingFinished', params: { requestId: 'req-child-live' } });
  assert.equal(wakeCalls, 1, 'live same-session same-origin child iframe must wake');
});

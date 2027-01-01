// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3121: forwarded mirror wheel steps (maps / chariox-wheel="1" / pageWheel) must aim once
// and dispatch CDP mouseWheel asynchronously so rapid 60 Hz gestures keep native cadence.
import assert from 'node:assert/strict';
import test from 'node:test';
import { mkdtemp, rm } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { KernelBrowserHost } from './kernel-browser-host.mjs';

test('row 3121: human viewer mirror scroll aims once and dispatches mouseWheel without awaiting renderer ack', async t => {
  const dir = await mkdtemp(path.join(os.tmpdir(), 'chariox-r3121-wheel-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const sent = [];
  const wheelAcks = [];
  let evalPoints = 0;
  let evalHitChecks = 0;
  const tab = { tab_id: 'tab-1', target_id: 'tgt-1', session_id: 'sess-1', document_id: 'doc-1', url: 'https://www.openstreetmap.org/', title: 'OSM' };
  const connection = {
    isOpen: () => true,
    async close() {},
    subscribe() { return () => {}; },
    async send(method, params) {
      sent.push({ method, params });
      if (method === 'Page.getFrameTree') {
        return { frameTree: { frame: { id: 'f1', loaderId: tab.document_id, url: tab.url } } };
      }
      if (method === 'Runtime.evaluate') {
        const expr = String(params?.expression ?? '');
        if (expr.includes('.point(')) {
          evalPoints++;
          return { result: { value: { x: 649, y: 317, visible: true } } };
        }
        if (expr.includes('.hitCheck(')) {
          evalHitChecks++;
          return { result: { value: true } };
        }
        return { result: { value: true } };
      }
      if (method === 'Input.dispatchMouseEvent' && params?.type === 'mouseWheel') {
        return await new Promise(resolve => wheelAcks.push(() => resolve({})));
      }
      return {};
    },
  };
  const host = new KernelBrowserHost(dir, { downloadDir: path.join(dir, 'dl'), executablePath: '/bin/true' });
  t.after(() => host.stop?.().catch(() => {}));
  host.generation = 1;
  host.tabs.set(tab.tab_id, tab);
  host.activeTarget = tab.target_id;
  host.observedDocuments.set('terminal:a', new Map([[tab.tab_id, tab.document_id]]));
  host.tabGroups = { cachedActive: () => tab.target_id, async openingInput() {} };
  host.nativeFront = async () => false;
  host.start = async () => {};
  host.isBrowserLive = () => true;
  const captureOpts = [];
  host.browser = {
    connection,
    running: () => true,
    async close() {},
    inputCapture: {
      displayLeases: new Map([['sess-1', {}]]),
      run: async (_conn, _sid, fn, opts) => { captureOpts.push(opts); return await fn(); },
    },
    async currentDocumentId() { return tab.document_id; },
    async targetSession() { return { connection, sessionId: 'sess-1' }; },
    async ensureFocusWorld() { return { connection, sessionId: 'sess-1', contextId: 1 }; },
    async resolvePageTarget() { return { connection, sessionId: 'sess-1', target_id: tab.target_id, document_id: tab.document_id }; },
  };
  const world = { connection, sessionId: 'sess-1', ref: 'globalThis.__m2', contextId: 1 };
  const stream = {
    id: 'm2-osm', wire: 2, tab_id: tab.tab_id, scope: 'terminal:a', audience: 'owner',
    generation: host.generation, expires: Date.now() + 60_000, document_id: tab.document_id,
    policy: host.protection, issued: 5, resetAt: 1, fallback: false, world,
    frames: new Map(), frameSlots: new Map(), ownScrolls: new Map(),
    identity: new Map(), attrSequence: new Map(),
  };
  host.mirror.streams.set(stream.id, stream);

  const req = host.requestNow({
    op: 'input',
    tab_id: tab.tab_id,
    generation: host.generation,
    document_id: tab.document_id,
    observed_by: 'terminal:a',
    input: {
      kind: 'mirror',
      subscription_id: stream.id,
      sequence: 5,
      action: { kind: 'scroll', node_id: 'n42', x: 100, y: 100, delta_x: 0, delta_y: -240 },
    },
  }, {});

  // Must finish promptly without waiting on the renderer's mouseWheel ack!
  const outcome = await Promise.race([
    req.then(() => 'resolved'),
    new Promise(resolve => setTimeout(() => resolve('blocked-on-wheel-ack'), 80)),
  ]);
  for (const ack of wheelAcks) ack();
  await req;

  assert.equal(outcome, 'resolved', 'human viewer mirror scroll must dispatch mouseWheel asynchronously');
  assert.equal(evalPoints, 1, 'mirror scroll must resolve point once via late aim');
  assert.equal(evalHitChecks, 0, 'mirror scroll without intermediate inputGuard must not run redundant hitCheck');
  assert.equal(captureOpts[0]?.resumeFocus, false, 'mirror scroll must not resume focus emulation');
  assert.equal(sent.filter(c => c.method === 'Input.dispatchMouseEvent' && c.params?.type === 'mouseWheel').length, 1);
});

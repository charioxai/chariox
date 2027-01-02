// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import test from 'node:test';
import vm from 'node:vm';
import { bootstrap } from '../bootstrap.mjs';
import { VISIBILITY } from '../call-bridge.mjs';
import { mountAppView } from '../client.mjs';

function makeMockMountEnv() {
  const winListeners = new Map();
  let lastHost = null;
  let attachCalls = [];

  const mockWindow = {
    addEventListener(type, fn) {
      if (!winListeners.has(type)) winListeners.set(type, new Set());
      winListeners.get(type).add(fn);
    },
    removeEventListener(type, fn) {
      winListeners.get(type)?.delete(fn);
    },
    dispatchMessage(source, origin, data) {
      for (const fn of [...(winListeners.get('message') ?? [])]) {
        fn({ source, origin, data });
      }
    },
    location: { origin: 'https://chariox.test', href: 'https://chariox.test/' },
  };

  const mockDocument = {
    defaultView: mockWindow,
    createElement(tag) {
      assert.equal(tag, 'iframe');
      const contentWindow = {
        postMessage(data, origin, transfer) {
          attachCalls.push({ data, origin, port: transfer?.[0] ?? null });
        },
      };
      const el = {
        tagName: 'IFRAME',
        style: {},
        contentWindow,
        setAttribute() {},
        remove() {},
      };
      lastHost = el;
      return el;
    },
  };

  const container = {
    ownerDocument: mockDocument,
    append() {},
  };

  return {
    container,
    mockWindow,
    getHost: () => lastHost,
    getAttachCalls: () => attachCalls,
  };
}

test('row 3430: mountAppView preserves setVisible(false) across host iframe reload and reattach', async (t) => {
  const env = makeMockMountEnv();
  const handle = mountAppView(env.container, {
    hostUrl: 'https://chariox.test/assets/app-view-host/host.html',
    bundle: { entry: 'app.js' },
    trust: { tier: 'builtin' },
    call: async () => ({}),
    timeoutMs: 2000,
  });
  t.after(() => handle.close({ force: true }));

  const host = env.getHost();
  assert.ok(host, 'host iframe created');

  // Initial host mount.
  env.mockWindow.dispatchMessage(host.contentWindow, 'https://chariox.test', { type: 'chariox.app-host.ready' });
  assert.equal(env.getAttachCalls().length, 1);
  const port1 = env.getAttachCalls()[0].port;
  t.after(() => { try { port1.close(); } catch {} });
  port1.postMessage({ type: 'chariox.app-host.mounted' });
  await handle.ready;

  // Put the App away (desktop.tsx calls setVisible(false)).
  const port1Events = [];
  port1.onmessage = (ev) => port1Events.push(ev.data);
  await handle.setVisible(false);
  await new Promise((r) => setTimeout(r, 20));
  assert.ok(
    port1Events.some((e) => e?.type === VISIBILITY && e?.visible === false),
    'initial setVisible(false) delivered on port1',
  );

  // Simulate host iframe reload while put away: host sends ready again -> client reattaches on a fresh port.
  env.mockWindow.dispatchMessage(host.contentWindow, 'https://chariox.test', { type: 'chariox.app-host.ready' });
  assert.equal(env.getAttachCalls().length, 2, 'client re-attached after host iframe reload');

  const reattach = env.getAttachCalls()[1];
  assert.equal(
    reattach.data.visible,
    false,
    're-attach message must carry visible: false so host/bootstrap start hidden before App script boots',
  );

  const port2 = reattach.port;
  t.after(() => { try { port2.close(); } catch {} });
  const port2Events = [];
  port2.onmessage = (ev) => port2Events.push(ev.data);
  port2.postMessage({ type: 'chariox.app-host.mounted' });
  await new Promise((r) => setTimeout(r, 30));

  assert.ok(
    port2Events.some((e) => e?.type === VISIBILITY && e?.visible === false),
    'reattached host port must also receive { type: VISIBILITY, visible: false }',
  );
});

test('row 3430: bootstrap honors initial visible:false synchronously and stays hidden across screen off/on cycles', async (t) => {
  const listeners = [];
  const docListeners = new Map();
  let nativeHidden = false;
  const fakeDoc = {
    addEventListener(type, fn) {
      if (!docListeners.has(type)) docListeners.set(type, new Set());
      docListeners.get(type).add(fn);
    },
    dispatchEvent(ev) {
      for (const fn of [...(docListeners.get(ev.type) ?? [])]) fn(ev);
    },
  };
  Object.defineProperty(fakeDoc, 'hidden', { configurable: true, get: () => nativeHidden });
  Object.defineProperty(fakeDoc, 'visibilityState', { configurable: true, get: () => (nativeHidden ? 'hidden' : 'visible') });

  const fakeParent = { postMessage() {} };
  const sandbox = {
    console,
    setTimeout,
    clearTimeout,
    Promise,
    Object,
    Array,
    Map,
    Set,
    WeakMap,
    Error,
    TypeError,
    Date,
    Math,
    JSON,
    Event: class Event { constructor(type) { this.type = type; } },
    CustomEvent: class CustomEvent { constructor(type, init) { this.type = type; this.detail = init?.detail; } },
    parent: fakeParent,
    document: fakeDoc,
    addEventListener: (type, fn) => listeners.push([type, fn]),
  };
  sandbox.globalThis = sandbox;
  vm.createContext(sandbox);
  vm.runInContext(`(${bootstrap.toString()})();`, sandbox);

  const channel = new MessageChannel();
  t.after(() => { channel.port1.close(); channel.port2.close(); });

  // Deliver initial port with visible: false (as host.mjs does when put-away App reloads).
  for (const [, fn] of listeners) {
    fn({ source: fakeParent, data: { type: 'chariox.app-view.port', visible: false }, ports: [channel.port2] });
  }

  // Must ALREADY be hidden synchronously before App script boots.
  assert.equal(fakeDoc.hidden, true, 'document.hidden must be true immediately after port attach with visible:false');
  assert.equal(fakeDoc.visibilityState, 'hidden');

  // Turn screen off and on twice while put away: document.hidden must stay true throughout.
  for (let i = 0; i < 2; i += 1) {
    nativeHidden = true;
    fakeDoc.dispatchEvent({ type: 'visibilitychange' });
    assert.equal(fakeDoc.hidden, true, `cycle ${i + 1} screen off: stays hidden`);
    nativeHidden = false;
    fakeDoc.dispatchEvent({ type: 'visibilitychange' });
    assert.equal(fakeDoc.hidden, true, `cycle ${i + 1} screen on while put away: MUST stay hidden`);
  }

  // When the user opens the App again, host sends VISIBILITY true -> document.hidden becomes false.
  channel.port1.postMessage({ type: VISIBILITY, visible: true });
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(fakeDoc.hidden, false, 'reopening App restores document.hidden === false');
  assert.equal(fakeDoc.visibilityState, 'visible');
});

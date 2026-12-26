// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import test from 'node:test';
import { mountAppView, prepareDormantAppView } from '../client.mjs';

function makeMoveBeforeDom({ withMoveBefore = true } = {}) {
  const windowListeners = new Set();
  const iframes = [];
  const view = {
    location: { href: 'https://app.example.test/terminal', origin: 'https://app.example.test' },
    addEventListener(type, fn) {
      if (type === 'message') windowListeners.add(fn);
    },
    removeEventListener(type, fn) {
      if (type === 'message') windowListeners.delete(fn);
    },
    dispatchMessage(event) {
      for (const fn of [...windowListeners]) fn(event);
    },
  };
  const containers = [];
  const makeContainer = () => {
    const container = {
      ownerDocument: null,
      children: [],
      append(child) {
        if (child.parentNode) {
          const idx = child.parentNode.children.indexOf(child);
          if (idx >= 0) child.parentNode.children.splice(idx, 1);
        }
        child.parentNode = container;
        child.isConnected = true;
        container.children.push(child);
      },
      ...(withMoveBefore ? {
        moveBefore(child, before) {
          container.moveBeforeCalls += 1;
          if (child.parentNode) {
            const idx = child.parentNode.children.indexOf(child);
            if (idx >= 0) child.parentNode.children.splice(idx, 1);
          }
          child.parentNode = container;
          child.isConnected = true;
          const pos = before ? container.children.indexOf(before) : -1;
          if (pos >= 0) container.children.splice(pos, 0, child);
          else container.children.push(child);
        },
      } : {}),
      moveBeforeCalls: 0,
    };
    containers.push(container);
    return container;
  };
  const ownerDocument = {
    defaultView: view,
    createElement(tag) {
      assert.equal(tag, 'iframe');
      const posted = [];
      const el = {
        tagName: 'IFRAME',
        ownerDocument,
        parentNode: null,
        title: '',
        src: '',
        style: { cssText: '', colorScheme: '' },
        isConnected: false,
        contentWindow: {
          posted,
          postMessage(data, origin, transfer) {
            posted.push({ data, origin, transfer });
          },
        },
        remove() {
          el.isConnected = false;
          if (el.parentNode) {
            const idx = el.parentNode.children.indexOf(el);
            if (idx >= 0) el.parentNode.children.splice(idx, 1);
            el.parentNode = null;
          }
        },
      };
      iframes.push(el);
      return el;
    },
  };
  const standby = makeContainer();
  standby.ownerDocument = ownerDocument;
  const slot = makeContainer();
  slot.ownerDocument = ownerDocument;
  return { view, standby, slot, iframes };
}

test('Row 1600 Step 2: prepareDormantAppView keeps App dormant until mountAppView adopts via moveBefore and activates', async () => {
  const { view, standby, slot, iframes } = makeMoveBeforeDom();
  const dormant = prepareDormantAppView(standby, {
    hostUrl: '/assets/app-view-host/trusted-host.html',
    bundle: { fake: true },
    trust: { fake: true },
    allowedOrigins: [],
    theme: { base: 'light', tokens: {} },
  });
  assert.equal(iframes.length, 1);
  assert.equal(standby.children.length, 1);
  assert.equal(dormant.isUsable(), true);

  // Static host reports ready -> dormant attach is sent with dormant: true (zero App script executed).
  view.dispatchMessage({
    source: iframes[0].contentWindow,
    origin: 'https://app.example.test',
    data: { type: 'chariox.app-host.ready' },
  });
  assert.equal(iframes[0].contentWindow.posted.length, 1);
  assert.equal(iframes[0].contentWindow.posted[0].data.type, 'chariox.app-host.attach');
  assert.equal(iframes[0].contentWindow.posted[0].data.dormant, true);
  const setupPort2 = iframes[0].contentWindow.posted[0].transfer[0];
  setupPort2.postMessage({ type: 'chariox.app-host.dormant-ready' });
  await dormant.ready;

  // Adopt into live window slot via moveBefore -> zero new iframe created, activate sent with fresh call port.
  const calls = [];
  const mounted = mountAppView(slot, {
    hostUrl: '/assets/app-view-host/trusted-host.html',
    dormant,
    bundle: { fake: true },
    trust: { fake: true },
    allowedOrigins: [],
    theme: { base: 'light', tokens: {} },
    call: async (method, input) => { calls.push({ method, input }); return { ok: true }; },
  });
  assert.equal(iframes.length, 1, 'must reuse dormant host iframe without creating a second one');
  assert.equal(slot.moveBeforeCalls, 1, 'must adopt dormant host via Element.prototype.moveBefore');
  assert.equal(standby.children.length, 0);
  assert.equal(slot.children[0], iframes[0]);
  assert.equal(dormant.isUsable(), false, 'dormant handle is take-once');
  assert.equal(iframes[0].contentWindow.posted.length, 2);
  assert.equal(iframes[0].contentWindow.posted[1].data.type, 'chariox.app-host.activate');

  const livePort2 = iframes[0].contentWindow.posted[1].transfer[0];
  livePort2.postMessage({ type: 'chariox.app-host.mounted' });
  await mounted.ready;
  assert.equal(calls.length, 0, 'no backend call fires until the activated page makes one');

  await mounted.close({ force: true });
  setupPort2.close();
  livePort2.close();
  assert.equal(slot.children.length, 0);
});

test('Row 1600 Step 2: early activation before host ready queues activate right after dormant attach without duplicate attach', async () => {
  const { view, standby, slot, iframes } = makeMoveBeforeDom();
  const dormant = prepareDormantAppView(standby, {
    hostUrl: '/assets/app-view-host/trusted-host.html',
    bundle: { fake: true },
    trust: { fake: true },
    allowedOrigins: [],
    theme: { base: 'dark', tokens: {} },
  });

  // Adopt before chariox.app-host.ready arrives
  const mounted = mountAppView(slot, {
    hostUrl: '/assets/app-view-host/trusted-host.html',
    dormant,
    bundle: { fake: true },
    trust: { fake: true },
    allowedOrigins: [],
    theme: { base: 'dark', tokens: {} },
    call: async () => ({}),
  });
  assert.equal(iframes.length, 1);
  assert.equal(iframes[0].contentWindow.posted.length, 0);

  view.dispatchMessage({
    source: iframes[0].contentWindow,
    origin: 'https://app.example.test',
    data: { type: 'chariox.app-host.ready' },
  });
  assert.equal(iframes[0].contentWindow.posted.length, 2, 'must send dormant attach followed by queued activate, never a second attach');
  assert.equal(iframes[0].contentWindow.posted[0].data.type, 'chariox.app-host.attach');
  assert.equal(iframes[0].contentWindow.posted[0].data.dormant, true);
  assert.equal(iframes[0].contentWindow.posted[1].data.type, 'chariox.app-host.activate');
  const setupPort2 = iframes[0].contentWindow.posted[0].transfer[0];
  const livePort2 = iframes[0].contentWindow.posted[1].transfer[0];
  livePort2.postMessage({ type: 'chariox.app-host.mounted' });
  await mounted.ready;
  await mounted.close({ force: true });
  setupPort2.close();
  livePort2.close();
});

test('Row 1600 Step 2: without moveBefore, mountAppView disposes dormant handle and uses normal opening', async () => {
  const { view, standby, slot, iframes } = makeMoveBeforeDom({ withMoveBefore: false });
  const dormant = prepareDormantAppView(standby, {
    hostUrl: '/assets/app-view-host/trusted-host.html',
    bundle: { fake: true },
    trust: { fake: true },
    allowedOrigins: [],
    theme: { base: 'light', tokens: {} },
  });
  const mounted = mountAppView(slot, {
    hostUrl: '/assets/app-view-host/trusted-host.html',
    dormant,
    bundle: { fake: true },
    trust: { fake: true },
    allowedOrigins: [],
    theme: { base: 'light', tokens: {} },
    call: async () => ({}),
  });
  assert.equal(iframes.length, 2, 'without moveBefore, mountAppView creates a normal fresh host iframe');
  assert.equal(iframes[0].isConnected, false, 'dormant iframe is disposed cleanly');
  view.dispatchMessage({
    source: iframes[1].contentWindow,
    origin: 'https://app.example.test',
    data: { type: 'chariox.app-host.ready' },
  });
  const port2 = iframes[1].contentWindow.posted[0].transfer[0];
  port2.postMessage({ type: 'chariox.app-host.mounted' });
  await mounted.ready;
  await mounted.close({ force: true });
  port2.close();
});

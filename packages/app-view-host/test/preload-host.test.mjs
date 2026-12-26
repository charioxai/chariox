// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import test from 'node:test';
import { mountAppView, preloadAppHost } from '../client.mjs';

function makeFakeDom() {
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
  const ownerDocument = {
    defaultView: view,
    createElement(tag) {
      assert.equal(tag, 'iframe');
      const posted = [];
      const el = {
        tagName: 'IFRAME',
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
          const idx = container.children.indexOf(el);
          if (idx >= 0) container.children.splice(idx, 1);
        },
      };
      iframes.push(el);
      return el;
    },
  };
  const container = {
    ownerDocument,
    children: [],
    append(child) {
      child.isConnected = true;
      container.children.push(child);
    },
  };
  return { view, container, iframes };
}

test('Row 1600: preloadAppHost overlaps static host load and mountAppView attaches immediately when ready', async () => {
  const { view, container, iframes } = makeFakeDom();
  const preloaded = preloadAppHost(container, '/assets/app-view-host/trusted-host.html');
  assert.equal(iframes.length, 1, 'preload creates one static host iframe immediately');
  assert.equal(container.children.length, 1);
  // Host finishes loading while kernel open is still in flight
  view.dispatchMessage({
    source: iframes[0].contentWindow,
    origin: 'https://app.example.test',
    data: { type: 'chariox.app-host.ready' },
  });

  const mounted = mountAppView(container, {
    hostUrl: '/assets/app-view-host/trusted-host.html',
    preloadedHost: preloaded,
    bundle: { fake: true },
    trust: { fake: true },
    allowedOrigins: [],
    theme: { base: 'dark', tokens: {} },
    call: async () => ({}),
  });
  assert.equal(iframes.length, 1, 'mountAppView reuses the preloaded host iframe instead of creating a second one');
  assert.equal(iframes[0].contentWindow.posted.length, 1, 'attach is posted immediately without waiting for another ready');
  assert.equal(iframes[0].contentWindow.posted[0].data.type, 'chariox.app-host.attach');
  assert.equal(iframes[0].style.colorScheme, 'dark');
  const port2 = iframes[0].contentWindow.posted[0].transfer[0];
  port2.postMessage({ type: 'chariox.app-host.mounted' });
  await mounted.ready;
  await mounted.close({ force: true });
  port2.close();
  assert.equal(container.children.length, 0, 'close removes the host iframe cleanly');
});

test('Row 1600: mountAppView disposes a mismatched preloaded host (e.g. untrusted fallback) and mounts fresh', async () => {
  const { view, container, iframes } = makeFakeDom();
  const preloaded = preloadAppHost(container, '/assets/app-view-host/trusted-host.html');
  assert.equal(iframes.length, 1);

  const mounted = mountAppView(container, {
    hostUrl: '/assets/app-view-host/host.html',
    preloadedHost: preloaded,
    bundle: { fake: true },
    trust: { fake: true },
    call: async () => ({}),
  });
  assert.equal(iframes.length, 2, 'mismatched hostUrl creates the requested host iframe');
  assert.equal(iframes[0].isConnected, false, 'unused trusted preloaded host is removed immediately');
  assert.equal(container.children.length, 1);
  assert.equal(container.children[0], iframes[1]);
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

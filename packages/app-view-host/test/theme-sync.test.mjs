import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import {
  THEME,
  normalizeThemePayload,
  readHostEvent,
  relayCalls,
  themeStylesheetHref,
} from '../call-bridge.mjs';
import { renderAppDocument } from '../document.mjs';
import { bootstrap } from '../bootstrap.mjs';

const NORD_THEME = {
  base: 'dark',
  tokens: {
    paper: '#292f3a',
    panel: '#3b4252',
    desktop: '#20252e',
    ink: '#eceff4',
    muted: '#c4d0e2',
    line: '#5a657d',
    accent: '#88c0d0',
    'on-accent': '#2e3440',
    'action-fill': '#88c0d0',
    'action-label': '#292f3a',
    'surface-selected': '#4c566a',
    'surface-hover': 'color-mix(in srgb, #eceff4 5.5%, transparent)',
    'status-idle': '#a7cc90',
    'status-unread': '#81a1c1',
    warning: '#ebcb8b',
    danger: '#f5adb4',
  },
};

test('Row 1155: call-bridge validates Chariox theme payloads and rejects CSS injection vectors', () => {
  const clean = normalizeThemePayload(NORD_THEME);
  assert.equal(clean.type, THEME);
  assert.equal(clean.base, 'dark');
  assert.equal(clean.tokens.paper, '#292f3a');
  assert.equal(clean.tokens['surface-hover'], 'color-mix(in srgb, #eceff4 5.5%, transparent)');
  assert.deepEqual(readHostEvent(clean), clean);

  // Reject invalid bases, unknown token names, and unsafe CSS payloads
  assert.throws(() => normalizeThemePayload({ base: 'sepia', tokens: {} }), /INVALID_THEME|Theme must specify/);
  assert.throws(() => normalizeThemePayload({ base: 'dark', tokens: { evil: '#fff' } }));
  assert.throws(() => normalizeThemePayload({ base: 'dark', tokens: { paper: 'url(https://evil.example/x)' } }));
  assert.throws(() => normalizeThemePayload({ base: 'dark', tokens: { paper: '#000; body { display: none }' } }));
  assert.throws(() => normalizeThemePayload({ base: 'dark', tokens: { paper: 'var(--other)' } }));
  assert.throws(() => normalizeThemePayload({ base: 'dark', tokens: { paper: 'rgb(0 0 0' } }));

  const href = themeStylesheetHref(clean);
  assert.ok(href?.startsWith('data:text/css;base64,'));
  const css = Buffer.from(href.slice('data:text/css;base64,'.length), 'base64').toString('utf8');
  assert.match(css, /^:root\{color-scheme:dark;--chariox-theme:dark;.*--chariox-paper:#292f3a;.*\}$/);
});

test('Row 1155: renderAppDocument stamps initial data-theme and CSP-safe theme stylesheet link', async () => {
  const html = await renderAppDocument(
    { rootId: 'app-root', style: 'body{background:var(--chariox-paper)}', script: 'console.log(1);' },
    [],
    NORD_THEME,
  );
  assert.match(html, /^<!doctype html><html data-theme="dark" data-chariox-theme="dark"><head>/);
  assert.match(html, /<link id="chariox-theme-sheet" rel="stylesheet" href="data:text\/css;base64,[A-Za-z0-9+/=]+">/);
  // CSP still forbids unsafe-inline styles
  assert.match(html, /style-src data: blob:;/);

  const unthemed = await renderAppDocument({ rootId: 'app-root', style: '', script: 'console.log(1);' });
  assert.match(unthemed, /^<!doctype html><html><head>/);
  assert.doesNotMatch(unthemed, /<link id="chariox-theme-sheet"/);
});

test('Row 1155: relayCalls forwards THEME host events and bootstrap updates data-theme, sheet, and listeners live', async () => {
  const hostToClient = new MessageChannel();
  const hostToApp = new MessageChannel();
  const stopRelay = relayCalls(hostToApp.port1, hostToClient.port1);

  try {
    let headSheet = null;
    const dataset = { theme: 'light', charioxTheme: 'light' };
    const headChildren = [];
    const seen = [];
    const doc = {
      documentElement: {
        dataset,
        dispatchEvent(ev) {
          seen.push(ev);
          return true;
        },
      },
      head: {
        prepend(node) {
          headChildren.unshift(node);
          if (node.id === 'chariox-theme-sheet') headSheet = node;
        },
      },
      getElementById(id) {
        return id === 'chariox-theme-sheet' ? headSheet : null;
      },
      createElement(tag) {
        return { tagName: tag.toUpperCase(), id: '', rel: '', href: '' };
      },
    };
    const listeners = [];
    const fakeParent = {};
    const sandbox = {
      document: doc,
      parent: fakeParent,
      CustomEvent,
      addEventListener(type, fn) {
        if (type === 'message') listeners.push(fn);
      },
      btoa,
      atob,
      TextEncoder,
      TextDecoder,
      DOMException,
      Uint8Array,
      Object,
      Map,
      Set,
      Array,
      Promise,
      Number,
      String,
      Boolean,
      Error,
      TypeError,
      Math,
      Date,
      JSON,
      crypto: globalThis.crypto,
    };
    sandbox.globalThis = sandbox;
    vm.runInNewContext(`(${bootstrap.toString()})();`, sandbox);

    for (const fn of listeners) {
      fn({ source: fakeParent, data: { type: 'chariox.app-view.port' }, ports: [hostToApp.port2] });
    }

    hostToClient.port2.postMessage(normalizeThemePayload(NORD_THEME));
    await new Promise(resolve => setTimeout(resolve, 25));

    assert.equal(dataset.theme, 'dark');
    assert.equal(dataset.charioxTheme, 'dark');
    assert.ok(headSheet && headSheet.href.startsWith('data:text/css;base64,'));
    const decoded = Buffer.from(headSheet.href.slice('data:text/css;base64,'.length), 'base64').toString('utf8');
    assert.ok(decoded.includes('--chariox-paper:#292f3a'));
    assert.ok(decoded.includes('--chariox-panel:#3b4252'));
    assert.equal(seen.length, 1);
    assert.equal(seen[0].type, 'chariox:themechange');
    assert.equal(seen[0].detail.base, 'dark');
    assert.equal(seen[0].detail.tokens.paper, '#292f3a');

    // Switch live to light Original theme
    hostToClient.port2.postMessage(normalizeThemePayload({
      base: 'light',
      tokens: { paper: '#f8f7ef', panel: '#fffef5', ink: '#25211f' },
    }));
    await new Promise(resolve => setTimeout(resolve, 25));

    assert.equal(dataset.theme, 'light');
    assert.equal(dataset.charioxTheme, 'light');
    assert.equal(seen.length, 2);
    assert.equal(seen[1].detail.base, 'light');
    assert.equal(seen[1].detail.tokens.paper, '#f8f7ef');
  } finally {
    stopRelay();
    hostToClient.port1.close();
    hostToClient.port2.close();
    hostToApp.port1.close();
    hostToApp.port2.close();
  }
});

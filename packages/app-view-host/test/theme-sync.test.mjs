import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import {
  APP_PUBLIC_THEME_TOKENS,
  THEME,
  filterThemePayload,
  normalizeThemePayload,
  readHostEvent,
  relayCalls,
  themeStylesheetHref,
} from '../call-bridge.mjs';
import { renderAppDocument, renderHostDocument } from '../document.mjs';
import { bootstrap } from '../bootstrap.mjs';

const NORD_THEME = {
  base: 'dark',
  look: 'nord',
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
    'status-waiting': '#ebcb8b',
    warning: '#ebcb8b',
    danger: '#f5adb4',
    'call-decline-fill': '#bf4038',
    'call-action-label': '#ffffff',
    mist: 'color-mix(in srgb, #172a3d 70%, transparent)',
    glass: 'color-mix(in srgb, #172a3d 62%, transparent)',
    lens: 'color-mix(in srgb, #172a3d 94%, transparent)',
    'body-glass': 'color-mix(in srgb, #292f3a 36%, transparent)',
    'card-glass': 'color-mix(in srgb, #3b4252 64%, transparent)',
    frost: 'blur(12px)',
    edge: 'color-mix(in srgb, #eceff4 23%, transparent)',
    'panel-edge': '#88c0d0',
    shine: '#ffffff35',
    lift: 'inset 0 1px #ffffff35, 0 12px 26px -8px #0d081544',
    'frame-curve': '28px 4px',
    'pane-curve': '18px 3px',
    'button-curve': '14px 3px',
    cut: 'round',
  },
};

const OPAL_DARK_THEME = {
  base: 'dark',
  look: 'opal-dark',
  tokens: {
    paper: '#161822',
    panel: '#1d2030',
    ink: '#eef1f9',
    'body-glass': 'color-mix(in srgb, #161822 36%, transparent)',
    'card-glass': 'color-mix(in srgb, #1d2030 64%, transparent)',
    frost: 'blur(12px)',
    'frame-curve': '8px 29px',
    'pane-curve': '6px 21px',
    'button-curve': '4px 14px',
    cut: 'superellipse(0.55)',
  },
};

test('Row 1155: call-bridge validates Chariox palette, glass, and radii theme payloads and rejects CSS injection vectors', () => {
  const clean = normalizeThemePayload(NORD_THEME);
  assert.equal(clean.type, THEME);
  assert.equal(clean.base, 'dark');
  assert.equal(clean.look, 'nord');
  assert.equal(clean.tokens.paper, '#292f3a');
  assert.equal(clean.tokens['body-glass'], 'color-mix(in srgb, #292f3a 36%, transparent)');
  assert.equal(clean.tokens.frost, 'blur(12px)');
  assert.equal(clean.tokens['call-decline-fill'], '#bf4038');
  assert.equal(clean.tokens['call-action-label'], '#ffffff');
  assert.equal(clean.tokens['frame-curve'], '28px 4px');
  assert.deepEqual(readHostEvent(clean), clean);

  const opal = normalizeThemePayload(OPAL_DARK_THEME);
  assert.equal(opal.look, 'opal-dark');
  assert.equal(opal.tokens.cut, 'superellipse(0.55)');

  // Elliptical multi-value radii (Dracula) pass cleanly
  const dracula = normalizeThemePayload({
    base: 'dark',
    look: 'dracula',
    tokens: { 'frame-curve': '48px 48px 4px 4px / 23px 23px 4px 4px', cut: 'bevel' },
  });
  assert.equal(dracula.tokens['frame-curve'], '48px 48px 4px 4px / 23px 23px 4px 4px');

  // Reject invalid bases, bad looks, unknown token names, and unsafe CSS payloads
  assert.throws(() => normalizeThemePayload({ base: 'sepia', tokens: {} }), /INVALID_THEME|Theme must specify/);
  assert.throws(() => normalizeThemePayload({ base: 'dark', look: 'bad look!', tokens: {} }));
  assert.throws(() => normalizeThemePayload({ base: 'dark', tokens: { evil: '#fff' } }));
  assert.throws(() => normalizeThemePayload({ base: 'dark', tokens: { paper: 'url(https://evil.example/x)' } }));
  assert.throws(() => normalizeThemePayload({ base: 'dark', tokens: { paper: '#000; body { display: none }' } }));
  assert.throws(() => normalizeThemePayload({ base: 'dark', tokens: { paper: 'var(--other)' } }));
  assert.throws(() => normalizeThemePayload({ base: 'dark', tokens: { paper: 'attr(data-secret)' } }));
  assert.throws(() => normalizeThemePayload({ base: 'dark', tokens: { paper: 'rgb(0 0 0' } }));
  assert.throws(() => normalizeThemePayload({ base: 'dark', tokens: { 'frame-curve': '8px // comment' } }));

  const href = themeStylesheetHref(clean);
  assert.ok(href?.startsWith('data:text/css;base64,'));
  const css = Buffer.from(href.slice('data:text/css;base64,'.length), 'base64').toString('utf8');
  assert.match(css, /^:root\{--chariox-theme:dark;.*--chariox-paper:#292f3a;.*--chariox-body-glass:color-mix\(in srgb, #292f3a 36%, transparent\);.*--chariox-frost:blur\(12px\);.*\}$/);
  // Third-party opt-in guarantee: theme sheet never forces color-scheme or body styles
  assert.ok(!css.includes('color-scheme:'), 'theme stylesheet must not force color-scheme on non-opt-in Apps');
});

test('Row 1155: renderAppDocument and renderHostDocument preserve opt-in isolation and transparent iframe compositing', async () => {
  const html = await renderAppDocument(
    { rootId: 'app-root', style: 'body{background:var(--chariox-body-glass)}', script: 'console.log(1);' },
    [],
    NORD_THEME,
  );
  assert.match(html, /^<!doctype html><html data-chariox-theme="dark" data-chariox-look="nord"><head>/);
  assert.ok(!html.includes(' data-theme='), 'host must not overwrite generic data-theme used by third-party Apps');
  assert.match(html, /<link id="chariox-theme-sheet" rel="stylesheet" href="data:text\/css;base64,[A-Za-z0-9+/=]+">/);
  // CSP still forbids unsafe-inline styles
  assert.match(html, /style-src data: blob:;/);

  const hostHtml = renderHostDocument('console.log("host");');
  assert.match(hostHtml, /background%3Atransparent/);
  assert.match(hostHtml, /color-scheme%3Alight%20dark/);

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
    const dataset = { theme: 'app-own-theme', charioxTheme: 'light' };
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

    assert.equal(dataset.theme, 'app-own-theme', 'bootstrap must not clobber third-party data-theme');
    assert.equal(dataset.charioxTheme, 'dark');
    assert.equal(dataset.charioxLook, 'nord');
    assert.ok(headSheet && headSheet.href.startsWith('data:text/css;base64,'));
    const decoded = Buffer.from(headSheet.href.slice('data:text/css;base64,'.length), 'base64').toString('utf8');
    assert.ok(decoded.includes('--chariox-paper:#292f3a'));
    assert.ok(decoded.includes('--chariox-body-glass:color-mix(in srgb, #292f3a 36%, transparent)'));
    assert.ok(decoded.includes('--chariox-frost:blur(12px)'));
    assert.ok(!decoded.includes('color-scheme:'));
    assert.equal(seen.length, 1);
    assert.equal(seen[0].type, 'chariox:themechange');
    assert.equal(seen[0].detail.base, 'dark');
    assert.equal(seen[0].detail.look, 'nord');
    assert.equal(seen[0].detail.tokens.paper, '#292f3a');
    assert.equal(seen[0].detail.tokens['pane-curve'], '18px 3px');

    // Switch live to Opal Dark (same dark base, different glass radii/cut)
    hostToClient.port2.postMessage(normalizeThemePayload(OPAL_DARK_THEME));
    await new Promise(resolve => setTimeout(resolve, 25));

    assert.equal(dataset.charioxTheme, 'dark');
    assert.equal(dataset.charioxLook, 'opal-dark');
    assert.equal(seen.length, 2);
    assert.equal(seen[1].detail.look, 'opal-dark');
    assert.equal(seen[1].detail.tokens.cut, 'superellipse(0.55)');

    // Switch live to light Original theme
    hostToClient.port2.postMessage(normalizeThemePayload({
      base: 'light',
      look: 'original',
      tokens: { paper: '#f8f7ef', panel: '#fffef5', ink: '#25211f', frost: 'none' },
    }));
    await new Promise(resolve => setTimeout(resolve, 25));

    assert.equal(dataset.theme, 'app-own-theme');
    assert.equal(dataset.charioxTheme, 'light');
    assert.equal(dataset.charioxLook, 'original');
    assert.equal(seen.length, 3);
    assert.equal(seen[2].detail.base, 'light');
    assert.equal(seen[2].detail.tokens.paper, '#f8f7ef');
    assert.equal(seen[2].detail.tokens.frost, 'none');
  } finally {
    stopRelay();
    hostToClient.port1.close();
    hostToClient.port2.close();
    hostToApp.port1.close();
    hostToApp.port2.close();
  }
});

test('Row 1155: third-party Apps receive only light/dark and public palette colours (no look ID, glass, blur, rims, or radii)', async () => {
  const full = {
    ...NORD_THEME,
    tokens: {
      ...NORD_THEME.tokens,
      chrome: '#232831',
      'frame-surface': '#292f3a',
      'pane-surface': '#3b4252',
    },
  };
  const scoped = filterThemePayload(full, { builtIn: false });
  assert.equal(scoped?.type, THEME);
  assert.equal(scoped?.base, 'dark');
  assert.equal('look' in scoped, false, 'third-party payload must omit look ID');
  assert.deepEqual(Object.keys(scoped.tokens).sort(), [...APP_PUBLIC_THEME_TOKENS].sort());
  for (const forbidden of [
    'call-decline-fill', 'call-action-label',
    'chrome', 'frame-surface', 'pane-surface',
    'mist', 'glass', 'lens', 'body-glass', 'card-glass',
    'frost', 'edge', 'panel-edge', 'shine', 'lift',
    'frame-curve', 'pane-curve', 'button-curve', 'cut',
  ]) {
    assert.equal(Object.prototype.hasOwnProperty.call(scoped.tokens, forbidden), false, `must strip ${forbidden}`);
  }

  const html = await renderAppDocument(
    { rootId: 'app-root', style: '', script: 'console.log(1);' },
    [],
    scoped,
  );
  assert.match(html, /^<!doctype html><html data-chariox-theme="dark"><head>/);
  assert.ok(!html.includes('data-chariox-look'), 'third-party document must not receive data-chariox-look');
  const hrefMatch = /<link id="chariox-theme-sheet" rel="stylesheet" href="data:text\/css;base64,([A-Za-z0-9+/=]+)">/.exec(html);
  assert.ok(hrefMatch);
  const css = Buffer.from(hrefMatch[1], 'base64').toString('utf8');
  assert.ok(css.includes('--chariox-paper:#292f3a'));
  assert.ok(css.includes('--chariox-ink:#eceff4'));
  assert.ok(!css.includes('--chariox-body-glass'));
  assert.ok(!css.includes('--chariox-frost'));
  assert.ok(!css.includes('--chariox-pane-curve'));
  assert.ok(!css.includes('--chariox-cut'));

  // relayCalls with includeBuiltinTheme: false strips built-in-only fields on live updates
  const hostToClient = new MessageChannel();
  const hostToApp = new MessageChannel();
  const stopRelay = relayCalls(hostToApp.port1, hostToClient.port1, { includeBuiltinTheme: false });
  try {
    const received = [];
    hostToApp.port2.onmessage = event => received.push(event.data);
    hostToClient.port2.postMessage(normalizeThemePayload(OPAL_DARK_THEME));
    await new Promise(resolve => setTimeout(resolve, 25));
    assert.equal(received.length, 1);
    assert.equal(received[0].base, 'dark');
    assert.equal('look' in received[0], false);
    assert.equal(received[0].tokens.paper, '#161822');
    assert.equal(received[0].tokens['body-glass'], undefined);
    assert.equal(received[0].tokens.frost, undefined);
    assert.equal(received[0].tokens.cut, undefined);
  } finally {
    stopRelay();
    hostToClient.port1.close();
    hostToClient.port2.close();
    hostToApp.port1.close();
    hostToApp.port2.close();
  }
});

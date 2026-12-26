// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import test from 'node:test';
import {
  THEME,
  filterThemePayload,
  fontStylesheetHref,
  readHostEvent,
  readThemePayload,
  themeStylesheetHref,
} from '../call-bridge.mjs';
import { renderAppDocument } from '../document.mjs';

const sampleFontFace = {
  family: 'Instrument Sans',
  dataUrl: 'data:font/woff2;base64,d09GMgABAAAAAA==',
  format: 'woff2',
  weight: 400,
  unicodeRange: 'U+0000-00FF',
};

test('row 2550: built-in theme payload accepts ui-font/serif-font/mono-font and bundled fontFaces, and strips both for third-party Apps', () => {
  const raw = {
    type: THEME,
    base: 'light',
    look: 'opal-light',
    tokens: {
      ink: '#1a1a1a',
      'ui-font': '"Instrument Sans", "Avenir Next", sans-serif',
      'mono-font': '"Bitstream Vera Sans Mono", monospace',
    },
    fontFaces: [sampleFontFace],
  };

  const builtIn = filterThemePayload(raw, { builtIn: true });
  assert.ok(builtIn);
  assert.equal(builtIn.tokens['ui-font'], '"Instrument Sans", "Avenir Next", sans-serif');
  assert.equal(builtIn.tokens['mono-font'], '"Bitstream Vera Sans Mono", monospace');
  assert.deepEqual(builtIn.fontFaces, [sampleFontFace]);

  // Public third-party Apps keep only light/dark + palette colours (no look, no ui-font, no fontFaces).
  const thirdParty = filterThemePayload(raw, { builtIn: false });
  assert.ok(thirdParty);
  assert.deepEqual(thirdParty, { type: THEME, base: 'light', tokens: { ink: '#1a1a1a' } });

  // readHostEvent accepts built-in theme updates carrying fontFaces.
  assert.deepEqual(readHostEvent(raw), builtIn);

  // Stylesheets emit both --chariox-ui-font and CSP-safe @font-face data URL.
  const themeCss = Buffer.from(themeStylesheetHref(builtIn).split(',')[1], 'base64').toString('utf8');
  assert.match(themeCss, /--chariox-ui-font:"Instrument Sans", "Avenir Next", sans-serif/);
  const fontCss = Buffer.from(fontStylesheetHref(builtIn).split(',')[1], 'base64').toString('utf8');
  assert.match(fontCss, /@font-face\{font-family:"Instrument Sans";src:url\("data:font\/woff2;base64,d09GMgABAAAAAA=="\) format\("woff2"\);font-style:normal;font-weight:400;font-display:swap;unicode-range:U\+0000-00FF;\}/);
  assert.equal(fontStylesheetHref(thirdParty), null);
});

test('row 2550: malformed font tokens and unsafe fontFaces are rejected strictly', () => {
  for (const badFont of [
    '"Instrument Sans"; background: url(https://evil.test)',
    '"Instrument Sans',
    'url(https://evil.test/a.woff2)',
    'Instrument}body{color:red',
  ]) {
    assert.equal(readThemePayload({ base: 'light', tokens: { 'ui-font': badFont } }), null, badFont);
  }
  for (const badFace of [
    { ...sampleFontFace, dataUrl: 'https://evil.test/font.woff2' },
    { ...sampleFontFace, dataUrl: 'data:text/javascript;base64,YWxlcnQoMSk=' },
    { ...sampleFontFace, family: 'Bad"Family' },
    { ...sampleFontFace, format: 'svg' },
    { ...sampleFontFace, weight: 50 },
    { ...sampleFontFace, extra: true },
  ]) {
    assert.equal(readThemePayload({ base: 'light', fontFaces: [badFace] }), null, JSON.stringify(badFace));
  }
});

test('row 2550: renderAppDocument embeds #chariox-font-sheet without weakening CSP', async () => {
  const html = await renderAppDocument(
    { rootId: 'mail-root', style: 'body{font-family:var(--chariox-ui-font)}', script: 'console.log(1)' },
    [],
    {
      base: 'dark',
      look: 'opal-dark',
      tokens: { 'ui-font': '"Instrument Sans", sans-serif' },
      fontFaces: [sampleFontFace],
    },
    { deliverScriptViaPort: true },
  );
  assert.match(html, /id="chariox-font-sheet"/);
  assert.match(html, /id="chariox-theme-sheet"/);
  assert.match(html, /font-src data: blob:;/);
});

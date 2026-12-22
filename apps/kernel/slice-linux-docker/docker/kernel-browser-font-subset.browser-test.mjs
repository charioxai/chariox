// MIRROR-P2-FONTS-SUBSET in real Chromium: the viewer loads the subset and lays the page's text out as the whole face does.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import path from 'node:path';
import { readFileSync } from 'node:fs';
import { FontSubsets } from './kernel-browser-font-subset.mjs';
import { mirror2ObserverExpression } from './kernel-browser-mirror2-observer.mjs';

assert(process.env.MIRROR_LAB_NODE_MODULES && path.isAbsolute(process.env.MIRROR_LAB_NODE_MODULES));
const { chromium } = createRequire(path.join(process.env.MIRROR_LAB_NODE_MODULES, 'x.js'))('playwright-core');
const launch = () => chromium.launch({ executablePath: process.env.MIRROR_LAB_CHROME ?? '/opt/google/chrome/chrome', headless: true });
const whole = readFileSync(new URL('./fixtures/fonts/LiberationSans-Regular.woff2', import.meta.url));
const code = text => [...text].map(char => char.codePointAt(0));

test('MIRROR-P2-FONTS-SUBSET: Chromium loads the subset and measures the page text exactly as the whole face', async () => {
  const text = 'Hello, wörld! Fish & chips — £4.50 “quoted” fi ff AVATAR 0123456789';
  const subset = await new FontSubsets().subset(whole, async () => code(text));
  assert(subset.length < whole.length / 3);
  const browser = await launch();
  try {
    const page = await browser.newPage();
    await page.setContent('<body></body>');
    const widths = await page.evaluate(async ([text, faces]) => {
      const out = {};
      for (const [name, base64] of Object.entries(faces)) {
        const font = new FontFace(name, Uint8Array.from(atob(base64), c => c.charCodeAt(0)).buffer);
        await font.load(); document.fonts.add(font);
        const probe = document.createElement('span'); probe.style.cssText = `font:32px "${name}", monospace;white-space:pre`; probe.textContent = text; document.body.append(probe);
        out[name] = { status: font.status, width: probe.getBoundingClientRect().width, kerned: (() => { probe.textContent = 'AVATAR'; return probe.getBoundingClientRect().width; })() };
        probe.remove();
      }
      return out;
    }, [text, { Whole: whole.toString('base64'), Subset: Buffer.from(subset).toString('base64') }]);
    assert.deepEqual([widths.Whole.status, widths.Subset.status], ['loaded', 'loaded']);
    assert.equal(widths.Subset.width, widths.Whole.width);
    assert.equal(widths.Subset.kerned, widths.Whole.kerned, 'kerning survives');
  } finally { await browser.close(); }
});

// tailwindcss.com turns on Inter's character variants (font-feature-settings "cv11"...): hb-subset's default list keeps only
// the shaping features (kern, liga, ...), so the viewer drew the default glyphs and every line ran short of Chrome's.
test('MIRROR-P2-FONTS-SUBSET: every OpenType feature the page can turn on draws in the subset as in the whole face', async () => {
  const text = 'Office H2O x2 0123456789';
  const subset = await new FontSubsets().subset(whole, async () => code(text));
  const browser = await launch();
  try {
    const page = await browser.newPage();
    await page.setContent('<body></body>');
    const widths = await page.evaluate(async ([text, faces]) => {
      for (const [name, base64] of Object.entries(faces)) { const font = new FontFace(name, Uint8Array.from(atob(base64), c => c.charCodeAt(0)).buffer); await font.load(); document.fonts.add(font); }
      const width = (name, features) => { const probe = document.createElement('span'); probe.style.cssText = `font:32px "${name}", monospace;white-space:pre;font-feature-settings:${features}`; probe.textContent = text; document.body.append(probe); const value = probe.getBoundingClientRect().width; probe.remove(); return value; };
      return Object.fromEntries(['normal', '"sups"', '"subs"'].map(features => [features, { whole: width('Whole', features), subset: width('Subset', features) }]));
    }, [text, { Whole: whole.toString('base64'), Subset: Buffer.from(subset).toString('base64') }]);
    assert.notEqual(widths['"sups"'].whole, widths.normal.whole, 'the fixture face draws superiors narrower than its default figures');
    for (const [features, { whole: native, subset: viewer }] of Object.entries(widths)) assert.equal(viewer, native, `font-feature-settings: ${features}`);
  } finally { await browser.close(); }
});

test('MIRROR-P2-FONTS-SUBSET: the observer reports the characters a document can show, pseudo-element text and field values included', async () => {
  const browser = await launch();
  try {
    const page = await browser.newPage();
    await page.setContent('<style>i::before{content:"\\f507"} b::after{content:attr(data-x) "\\2192"} script{display:block}</style><p>h\u00e9llo \u0436</p><i></i><b data-x="\u00f1"></b><input value="q\u0153" placeholder="\u00df"><textarea>\u00fc</textarea><script>var hidden = "\u2603"</script>');
    await page.evaluate(mirror2ObserverExpression());
    const codes = await page.evaluate(() => globalThis.__charioxMirror2.get('font-subset-test').textCodePoints());
    const has = char => codes.includes(char.codePointAt(0));
    for (const char of ['h', '\u00e9', '\u0436', '\uf507', '\u00f1', '\u2192', '\u0153', '\u00df', '\u00fc']) assert.equal(has(char), true, char.codePointAt(0).toString(16));
    assert.equal(has('\u2603'), false, 'a script is not text');
  } finally { await browser.close(); }
});

test('row 1449: textCodePoints includes Shadow DOM and same-origin iframe pseudo-elements/text and omits password values', async () => {
  const browser = await launch();
  try {
    const page = await browser.newPage();
    await page.setContent(`<!doctype html><html><body>
      <div id="host"></div>
      <iframe id="child" srcdoc="<!doctype html><style>i::after{content:'\\e902'}</style><p>&#x03a9;</p><i></i><input value='&#x03b2;'>"></iframe>
      <input type="password" value="\u2605" placeholder="\u2606">
      <script>
        const sr = document.getElementById('host').attachShadow({ mode: 'open' });
        sr.innerHTML = '<style>span::before{content:"\\\\e901"}</style><span>\u0394</span>';
      </script>
    </body></html>`);
    await page.waitForFunction(() => Boolean(document.getElementById('child')?.contentDocument?.querySelector('i')));
    await page.evaluate(mirror2ObserverExpression());
    const codes = await page.evaluate(() => globalThis.__charioxMirror2.get('font-subset-test').textCodePoints());
    const has = char => codes.includes(char.codePointAt(0));
    assert.equal(has('\u0394'), true, 'Shadow DOM text must be included');
    assert.equal(has('\ue901'), true, 'Shadow DOM ::before icon glyph must be included');
    assert.equal(has('\u03a9'), true, 'same-origin iframe text must be included');
    assert.equal(has('\ue902'), true, 'same-origin iframe ::after icon glyph must be included');
    assert.equal(has('\u03b2'), true, 'same-origin iframe input value must be included');
    assert.equal(has('\u2606'), true, 'password placeholder must still be included');
    assert.equal(has('\u2605'), false, 'password input value must NOT leak into textCodePoints');
  } finally { await browser.close(); }
});

test('MP-08/MP-10 Row 1449: textCodePoints includes Shadow DOM pseudo-elements, ::marker, same-origin iframe text/pseudos, and masks passwords', async () => {
  const browser = await launch();
  try {
    const page = await browser.newPage();
    await page.setContent(`
      <style>li::marker{content:"\\2713 "}</style>
      <ul><li>item</li></ul>
      <div id="host"></div>
      <input type="password" value="pw\u03a9" placeholder="\u03b2">
      <iframe id="sub"></iframe>
      <script>
        const sr = document.getElementById('host').attachShadow({ mode: 'open' });
        sr.innerHTML = '<style>i::before{content:"\\\\f601"} span::after{content:"\\\\f602"}</style><i></i><span>\u0444</span>';
        const d = document.getElementById('sub').contentDocument;
        d.open();
        d.write('<!doctype html><style>em::before{content:"\\\\f603"}</style><p>\u044f</p><em></em><input value="\u0152" placeholder="\u00de">');
        d.close();
      </script>
    `);
    await page.evaluate(mirror2ObserverExpression());
    const codes = await page.evaluate(() => globalThis.__charioxMirror2.get('font-subset-shadow-test').textCodePoints());
    const has = char => codes.includes(char.codePointAt(0));
    for (const [label, char] of [
      ['li::marker', '\u2713'],
      ['shadow ::before icon', '\uf601'],
      ['shadow ::after icon', '\uf602'],
      ['shadow text', '\u0444'],
      ['iframe text', '\u044f'],
      ['iframe ::before icon', '\uf603'],
      ['iframe input value', '\u0152'],
      ['iframe input placeholder', '\u00de'],
      ['password placeholder', '\u03b2'],
      ['password bullet', '\u2022'],
    ]) assert.equal(has(char), true, `missing ${label} (U+${char.codePointAt(0).toString(16)})`);
    assert.equal(has('\u03a9'), false, 'password value characters must not leak into font subset codepoints');
  } finally { await browser.close(); }
});

import assert from 'node:assert/strict';
import test from 'node:test';
import vm from 'node:vm';
import { scriptFontsBinding, scriptFontsCss } from './browser-page-fonts.mjs';
import { installScriptFontRecorder } from './browser-page-font-recorder.mjs';

test('scriptFontsCss preserves font-variation-settings and font-variant descriptors and rejects unsafe values', () => {
  const css = scriptFontsCss([
    {
      family: 'VarSans',
      src: 'url(https://example.test/var.woff2) format("woff2")',
      base: 'https://example.test/',
      weight: '100 900',
      variationSettings: '"opsz" 14, "wght" 550',
      variant: 'small-caps',
    },
    {
      family: 'UnsafeVar',
      src: 'url(https://example.test/u.woff2)',
      base: 'https://example.test/',
      variationSettings: '"wght" 500; } body { color: red',
      variant: 'normal /* comment */',
    },
  ]);

  assert.match(css, /font-variation-settings:"opsz" 14, "wght" 550/);
  assert.match(css, /font-variant:small-caps/);
  assert.doesNotMatch(css, /body\s*\{/);
  assert.doesNotMatch(css, /\/\*/);
});

test('installScriptFontRecorder captures variationSettings and variant on add and setter updates while keeping native setter toString', async () => {
  const reports = [];
  class FakeFontFace {
    constructor(family, src, desc = {}) {
      this._family = family;
      this._variationSettings = desc.variationSettings ?? 'normal';
      this._variant = desc.variant ?? 'normal';
      this._style = desc.style ?? 'normal';
      this._weight = desc.weight ?? 'normal';
      this._stretch = desc.stretch ?? 'normal';
      this._unicodeRange = desc.unicodeRange ?? 'U+0-10FFFF';
      this._featureSettings = desc.featureSettings ?? 'normal';
      this._display = desc.display ?? 'auto';
      this._ascentOverride = desc.ascentOverride ?? 'normal';
      this._descentOverride = desc.descentOverride ?? 'normal';
      this._lineGapOverride = desc.lineGapOverride ?? 'normal';
      this._sizeAdjust = desc.sizeAdjust ?? '100%';
    }
    get family() { return this._family; }
    set family(v) { this._family = v; }
    get variationSettings() { return this._variationSettings; }
    set variationSettings(v) { this._variationSettings = v; }
    get variant() { return this._variant; }
    set variant(v) { this._variant = v; }
    get style() { return this._style; }
    set style(v) { this._style = v; }
    get weight() { return this._weight; }
    set weight(v) { this._weight = v; }
    get stretch() { return this._stretch; }
    set stretch(v) { this._stretch = v; }
    get unicodeRange() { return this._unicodeRange; }
    set unicodeRange(v) { this._unicodeRange = v; }
    get featureSettings() { return this._featureSettings; }
    set featureSettings(v) { this._featureSettings = v; }
    get display() { return this._display; }
    set display(v) { this._display = v; }
    get ascentOverride() { return this._ascentOverride; }
    set ascentOverride(v) { this._ascentOverride = v; }
    get descentOverride() { return this._descentOverride; }
    set descentOverride(v) { this._descentOverride = v; }
    get lineGapOverride() { return this._lineGapOverride; }
    set lineGapOverride(v) { this._lineGapOverride = v; }
    get sizeAdjust() { return this._sizeAdjust; }
    set sizeAdjust(v) { this._sizeAdjust = v; }
  }
  const set = new Set();
  const ctx = vm.createContext({
    [scriptFontsBinding]: payload => reports.push(JSON.parse(payload)),
    FontFace: FakeFontFace,
    document: { fonts: set, baseURI: 'https://example.test/' },
    queueMicrotask,
    btoa,
  });
  vm.runInContext('this.globalThis = this', ctx);
  vm.runInContext(`(${installScriptFontRecorder})(${JSON.stringify(scriptFontsBinding)})`, ctx);

  vm.runInContext(`
    const f = new FontFace('VarSans', 'url(/v.woff2)', { variationSettings: '"opsz" 14', variant: 'small-caps' });
    document.fonts.add(f);
    this.__f = f;
  `, ctx);
  await new Promise(r => queueMicrotask(r));
  assert.equal(reports.length, 1);
  assert.equal(reports[0][0].variationSettings, '"opsz" 14');
  assert.equal(reports[0][0].variant, 'small-caps');

  vm.runInContext(`
    this.__f.variationSettings = '"opsz" 32';
    this.__f.variant = 'normal';
  `, ctx);
  await new Promise(r => queueMicrotask(r));
  assert.equal(reports.length, 2);
  assert.equal(reports[1][0].variationSettings, '"opsz" 32');
  assert.equal(reports[1][0].variant, 'normal');

  const setterText = vm.runInContext(
    "Object.getOwnPropertyDescriptor(FontFace.prototype, 'variationSettings').set.toString()",
    ctx,
  );
  assert.equal(setterText, 'function set variationSettings() { [native code] }');
});

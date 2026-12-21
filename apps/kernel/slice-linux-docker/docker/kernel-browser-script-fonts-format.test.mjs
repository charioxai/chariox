// Row 1449: verify scriptFontsCss accepts CSS Fonts 4 variable-font format() strings,
// keeps fitting @font-face/@property rules within MAX_CSS instead of wiping everything to '',
// and installScriptFontRecorder coerces non-BufferSource src objects like WebIDL DOMString.
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { scriptFontsBinding, scriptFontsCss } from './browser-page-fonts.mjs';
import { installScriptFontRecorder } from './browser-page-font-recorder.mjs';

test('Row 1449: scriptFontsCss preserves CSS Fonts 4 variable-font format() hints and rejects unsafe hints', () => {
  const css = scriptFontsCss([
    {
      family: 'Inter',
      src: 'url(/fonts/inter-var.woff2) format("woff2 supports variations"), url(/fonts/inter.woff2) format("woff2") tech(variations, color-COLRv1)',
      base: 'https://example.test/app/',
      weight: '100 900',
    },
    // Unsafe / malformed hints must still be dropped.
    { family: 'BadSemi', src: 'url(/a.woff2) format("woff2;body{color:red}")', base: 'https://example.test/' },
    { family: 'BadNewline', src: 'url(/a.woff2) format("woff2\nsupports")', base: 'https://example.test/' },
    { family: 'BadEmpty', src: 'url(/a.woff2) format("")', base: 'https://example.test/' },
    { family: 'BadTechSpace', src: 'url(/a.woff2) tech("bad space")', base: 'https://example.test/' },
  ]);

  assert.match(
    css,
    /@font-face\{font-family:"Inter";src:url\("https:\/\/example\.test\/fonts\/inter-var\.woff2"\) format\("woff2 supports variations"\),url\("https:\/\/example\.test\/fonts\/inter\.woff2"\) format\("woff2"\) tech\(variations,color-COLRv1\);font-weight:100 900\}/,
  );
  assert.doesNotMatch(css, /BadSemi|BadNewline|BadEmpty|BadTechSpace/);
});

test('Row 1449: scriptFontsCss retains fitting @font-face and @property rules when total CSS exceeds 24 MiB budget', () => {
  // 7 * 4 MiB base64 fonts = 28 MiB > 24 MiB MAX_CSS.
  const fourMiB = 'A'.repeat(4 * 1024 * 1024);
  const faces = Array.from({ length: 7 }, (_, i) => ({
    family: `BigFont${i}`,
    data: fourMiB,
  }));
  faces.push({
    family: 'SmallTail',
    src: 'url(https://example.test/small.woff2) format("woff2")',
    base: 'https://example.test/',
  });
  const properties = [
    { name: '--theme-accent', syntax: '<color>', inherits: true, initialValue: '#0055ff' },
  ];

  const css = scriptFontsCss(faces, properties);
  assert.ok(css.length > 0 && css.length <= 24 * 1024 * 1024, `expected bounded non-empty CSS, got ${css.length}`);
  assert.match(css, /font-family:"BigFont0"/, 'earlier fitting fonts must be retained');
  assert.match(css, /font-family:"SmallTail"/, 'smaller subsequent fonts fitting remaining budget must be retained');
  assert.match(css, /@property --theme-accent\{syntax:"<color>";inherits:true;initial-value:#0055ff\}/, '@property rules must not be wiped by oversized fonts');
});

test('Row 1449: installScriptFontRecorder coerces non-BufferSource src objects via String()', async () => {
  const reports = [];
  const fontSet = new Set();
  class FakeFontFace {
    constructor(family, src) {
      this.family = family;
      this._src = String(src);
    }
  }
  const sandbox = {
    [scriptFontsBinding]: payload => reports.push(JSON.parse(payload)),
    FontFace: FakeFontFace,
    document: { fonts: fontSet, baseURI: 'https://example.test/app/' },
    btoa: s => Buffer.from(s, 'binary').toString('base64'),
    queueMicrotask: fn => Promise.resolve().then(fn),
  };
  const ctx = vm.createContext(sandbox);
  vm.runInContext(`(${installScriptFontRecorder})(${JSON.stringify(scriptFontsBinding)})`, ctx);
  vm.runInContext(`
    const srcObj = { toString() { return 'url(/inter.woff2) format("woff2 supports variations")'; } };
    document.fonts.add(new FontFace('Inter', srcObj));
  `, ctx);
  await new Promise(r => setTimeout(r, 20));

  assert.equal(reports.length, 1);
  assert.equal(reports[0].length, 1);
  assert.equal(reports[0][0].family, 'Inter');
  assert.equal(reports[0][0].src, 'url(/inter.woff2) format("woff2 supports variations")');
  assert.equal(reports[0][0].base, 'https://example.test/app/');
});

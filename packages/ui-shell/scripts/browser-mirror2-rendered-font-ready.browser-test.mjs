// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: mirror2RenderedFontReady() synthesizes the CSS font shorthand
// from longhands when getComputedStyle().font is "" (tabular-nums, font-variant-ligatures,
// font-optical-sizing, font-stretch, font-size-adjust) and unquotes ::before/::after content
// strings (ignoring alt-text after `/` and whitespace-only clearfixes).
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-fonts.ts')],
  bundle: true, format: 'iife', globalName: 'MirrorFonts', write: false,
})

test('MP-08/MP-10 Row 1449: mirror2RenderedFontReady handles empty computed font shorthand and unquoted generated content', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({
      contentType: 'text/html',
      body: `<!doctype html><style>
        @font-face { font-family: "UnloadedLatin"; src: url("https://viewer.invalid/missing.woff2"); unicode-range: U+0020-007F; }
        #tabular { font-family: sans-serif; font-size: 16px; font-variant-numeric: tabular-nums; }
        #lig-unloaded { font-family: "UnloadedLatin", sans-serif; font-size: 16px; font-variant-ligatures: none; }
        #clearfix::before { content: " "; font-family: "UnloadedLatin", sans-serif; }
        #alt-star::before { content: "★" / "Star"; font-family: "UnloadedLatin", sans-serif; }
        #latin-before::before { content: "A"; font-family: "UnloadedLatin", sans-serif; }
      </style>
      <div id="tabular">12345</div>
      <div id="lig-unloaded">code</div>
      <div id="clearfix"></div>
      <div id="alt-star"></div>
      <div id="latin-before"></div>`,
    })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    const check = id => {
      const el = document.getElementById(id)
      const cs = getComputedStyle(el)
      return { fontShorthand: cs.font, ready: MirrorFonts.mirror2RenderedFontReady(el, cs) }
    }
    return {
      tabular: check('tabular'),
      ligUnloaded: check('lig-unloaded'),
      clearfix: check('clearfix'),
      altStar: check('alt-star'),
      latinBefore: check('latin-before'),
    }
  })

  assert.equal(out.tabular.fontShorthand, '', 'Chrome 155 serializes tabular-nums font shorthand as empty string')
  assert.equal(out.tabular.ready, true, 'loaded system font with tabular-nums must report ready=true')
  assert.equal(out.ligUnloaded.fontShorthand, '', 'Chrome 155 serializes font-variant-ligatures:none shorthand as empty string')
  assert.equal(out.ligUnloaded.ready, false, 'unloaded webfont with font-variant-ligatures:none must still report ready=false')
  assert.equal(out.clearfix.ready, true, 'whitespace-only ::before clearfix must not block on unloaded webfont')
  assert.equal(out.altStar.ready, true, '::before non-Latin glyph with Latin alt text must not check quotes or alt text against Latin-only webfont')
  assert.equal(out.latinBefore.ready, false, '::before Latin glyph must still report ready=false when Latin webfont is unloaded')
})

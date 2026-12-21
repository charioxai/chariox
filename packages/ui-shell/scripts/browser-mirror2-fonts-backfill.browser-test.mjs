// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: Mirror2FontStyle.paint() must preserve loaded CSSFontFaceRule
// instances and @layer statements/blocks across pruned-to-full CSS backfills so SoundCloud/Vercel
// stylesheets do not evict loaded FontFaces and cause FOUT/CLS.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-fonts.ts')],
  bundle: true, format: 'iife', globalName: 'Mirror2Fonts', write: false,
})

test('Row 1449: ui-shell Mirror2FontStyle preserves loaded FontFaces and @layer rules across pruned-to-full CSS backfills', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><head><style id="s"></style></head><body><h1 class="hero">Hello</h1><p class="sub">World</p><div class="later">Later</div></body>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const fontUrl = URL.createObjectURL(Mirror2Fonts.mirror2AbsentFont())
    const styleEl = document.getElementById('s')
    const fs = new Mirror2Fonts.Mirror2FontStyle(styleEl)
    const pruned = [
      '@layer base, components, utilities;',
      `@font-face{font-family:"HeroFont";src:url("mr:f1") format("truetype");font-weight:400}`,
      `@font-face{font-family:"SubFont";src:url("mr:f1") format("truetype");font-weight:700}`,
      '@layer base{',
      '  @font-face{font-family:"LayerFont";src:url("mr:f1") format("truetype");font-weight:500}',
      '  .hero{font-family:"HeroFont",sans-serif;color:rgb(10, 20, 30)}',
      '}',
      '@layer utilities{.init{display:block}}',
    ].join('\n')
    const resolve = text => text.replaceAll('mr:f1', fontUrl)
    fs.set(pruned)
    fs.paint(resolve)
    fs.attach()

    const facesBefore = [...document.fonts]
    await Promise.all(facesBefore.map(f => f.load()))
    const loadedBefore = facesBefore.map(f => `${f.family}:${f.status}`)

    // Backfill adds rules before, between, inside @layer base, and after @font-face rules (dirty=true + rule count changes).
    const full = [
      '@layer base, components, utilities;',
      '.pre{margin:0}',
      `@font-face{font-family:"HeroFont";src:url("mr:f1") format("truetype");font-weight:400}`,
      '.mid{padding:4px}',
      `@font-face{font-family:"SubFont";src:url("mr:f1") format("truetype");font-weight:700}`,
      '@layer base{',
      '  .layer-pre{display:block}',
      '  @font-face{font-family:"LayerFont";src:url("mr:f1") format("truetype");font-weight:500}',
      '  .hero{font-family:"HeroFont",sans-serif;color:rgb(10, 20, 30)}',
      '  .later{color:rgb(1, 2, 3)}',
      '}',
      '@layer utilities{.init{display:block}.sub{font-family:"SubFont",sans-serif;color:rgb(4, 5, 6)}}',
    ].join('\n')
    fs.set(full)
    fs.paint(resolve)
    fs.attach()

    const facesAfter = [...document.fonts]
    const preserved = facesBefore.every(f => facesAfter.includes(f) && f.status === 'loaded')
    const laterColor = getComputedStyle(document.querySelector('.later')).color
    const subColor = getComputedStyle(document.querySelector('.sub')).color
    URL.revokeObjectURL(fontUrl)
    return {
      loadedBefore,
      countBefore: facesBefore.length,
      countAfter: facesAfter.length,
      preserved,
      laterColor,
      subColor,
    }
  })

  assert.equal(out.countBefore, 3)
  assert.equal(out.countAfter, 3)
  assert.equal(out.preserved, true, `loaded FontFace instances must survive pruned-to-full backfill: ${JSON.stringify(out)}`)
  assert.equal(out.laterColor, 'rgb(1, 2, 3)')
  assert.equal(out.subColor, 'rgb(4, 5, 6)')
})

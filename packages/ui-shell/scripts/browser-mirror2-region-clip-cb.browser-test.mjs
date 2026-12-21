// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: ancestorClipRect recognizes individual CSS transforms (translate/rotate/scale),
// will-change containing-block properties, and content-visibility:auto/hidden, while skipping display:contents.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-region-composite.ts')],
  bundle: true, format: 'iife', globalName: 'Comp', write: false,
})

test('MP-08/MP-10 Row 1449: ancestorClipRect clips fixed/absolute regions under modern CSS containing blocks and skips display:contents', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><iframe id="mirror" style="width:760px;height:560px;border:0"></iframe>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    const mirror = document.getElementById('mirror')
    const doc = mirror.contentDocument
    doc.body.innerHTML = `
      <style>
        body{margin:0}
        .c{margin:20px;width:120px;height:60px;overflow:hidden}
        .f{position:fixed;left:0;top:0;width:200px;height:100px}
      </style>
      <div class="c" id="cTranslate" style="translate:0 0"><canvas class="f" id="fTranslate"></canvas></div>
      <div class="c" id="cWillChange" style="will-change:transform"><canvas class="f" id="fWillChange"></canvas></div>
      <div class="c" id="cContentVis" style="content-visibility:auto"><canvas class="f" id="fContentVis"></canvas></div>
      <div class="c" id="cPlain"><canvas class="f" id="fPlain"></canvas></div>
      <div class="c" id="cTransformOrigin" style="will-change:transform-origin"><canvas class="f" id="fTransformOrigin"></canvas></div>
      <div id="cContents" style="display:contents;overflow:hidden;translate:0 0;rotate:30deg;width:50px;height:50px"><video id="vContents" style="display:block;width:100px;height:40px"></video></div>
    `
    return {
      translate: Comp.ancestorClipRect(doc.getElementById('fTranslate'), document) ?? null,
      willChange: Comp.ancestorClipRect(doc.getElementById('fWillChange'), document) ?? null,
      contentVis: Comp.ancestorClipRect(doc.getElementById('fContentVis'), document) ?? null,
      plain: Comp.ancestorClipRect(doc.getElementById('fPlain'), document) ?? null,
      transformOrigin: Comp.ancestorClipRect(doc.getElementById('fTransformOrigin'), document) ?? null,
      contents: Comp.ancestorClipRect(doc.getElementById('vContents'), document) ?? null,
      contentsComposited: Comp.compositedSize(doc.getElementById('vContents'), [100, 40], document) ?? null,
    }
  })

  assert.ok(out.translate && Math.round(out.translate.right - out.translate.left) === 120, `translate:0 0 + overflow:hidden must clip fixed child to 120px, got ${JSON.stringify(out.translate)}`)
  assert.ok(out.willChange && Math.round(out.willChange.right - out.willChange.left) === 120, `will-change:transform + overflow:hidden must clip fixed child to 120px, got ${JSON.stringify(out.willChange)}`)
  assert.ok(out.contentVis && Math.round(out.contentVis.right - out.contentVis.left) === 120, `content-visibility:auto + overflow:hidden must clip fixed child to 120px, got ${JSON.stringify(out.contentVis)}`)
  assert.equal(out.plain, null, 'plain overflow:hidden without containing block must NOT clip position:fixed child')
  assert.equal(out.transformOrigin, null, 'will-change:transform-origin must NOT false-positive as fixed containing block')
  assert.equal(out.contents, null, 'display:contents ancestor with overflow:hidden/translate must NOT clip child')
  assert.equal(out.contentsComposited, null, 'display:contents ancestor with rotate must NOT mark child <video> as composited')
})

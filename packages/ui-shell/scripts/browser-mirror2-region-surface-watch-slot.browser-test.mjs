// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: watchOverlayMovement tracks MutationObserver/ResizeObserver across assignedSlot
// into Shadow DOM containers so composited region overlays reposition immediately when Shadow wrappers shift or resize.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-region-surface.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Surf', write: false,
})

test('MP-08/MP-10 Row 1449: composited region overlay follows Shadow DOM wrapper style mutations and sibling resizes across assignedSlot', async t => {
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

  const out = await page.evaluate(async () => {
    const mirror = document.getElementById('mirror')
    const doc = mirror.contentDocument
    doc.body.style.cssText = 'margin:0;width:760px;height:560px;overflow:hidden'
    doc.body.innerHTML = `<div id="stageHost" style="width:760px;height:560px"><canvas id="slottedCanvas" width="120" height="80" style="display:block;width:120px;height:80px"></canvas></div>`
    const sr = doc.getElementById('stageHost').attachShadow({ mode: 'open' })
    sr.innerHTML = `<div id="stage" style="display:block;padding-left:0px"><div id="spacer" style="height:0px"></div><slot></slot></div>`

    const canvas = doc.getElementById('slottedCanvas')
    const surface = await Surf.openMirror2RegionSurface(canvas, [120, 80], document, () => () => {}, undefined, true)
    const srcCanvas = document.createElement('canvas')
    srcCanvas.width = 120; srcCanvas.height = 80
    surface.present(srcCanvas, { x: 0, y: 0, width: 120, height: 80, scale: 1 })

    const waitFrames = () => new Promise(r => doc.defaultView.requestAnimationFrame(() => doc.defaultView.requestAnimationFrame(r)))
    await waitFrames()
    const patch = doc.documentElement.querySelector('[data-chariox-region-video]')
    const rect0 = patch.getBoundingClientRect()

    // 1. Mutate Shadow DOM wrapper style (transform -> translateX(140px)): NO element box resizes; only MutationObserver across assignedSlot catches it!
    sr.getElementById('stage').style.transform = 'translateX(140px)'
    await waitFrames()
    const rect1 = patch.getBoundingClientRect()
    const canvasRect1 = canvas.getBoundingClientRect()

    // 2. Grow Shadow DOM sibling #spacer (height -> 90px) without mutating #stage attributes: ResizeObserver on #stage must catch it!
    sr.getElementById('spacer').style.height = '90px'
    await waitFrames()
    const rect2 = patch.getBoundingClientRect()
    const canvasRect2 = canvas.getBoundingClientRect()

    surface.close()
    return {
      x0: Math.round(rect0.x), y0: Math.round(rect0.y),
      x1: Math.round(rect1.x), canvasX1: Math.round(canvasRect1.x),
      y2: Math.round(rect2.y), canvasY2: Math.round(canvasRect2.y),
    }
  })

  assert.equal(out.x0, 0, `initial patch x should be 0, got ${out.x0}`)
  assert.equal(out.x1, out.canvasX1, `patch x (${out.x1}) must follow Shadow DOM wrapper paddingLeft shift (${out.canvasX1})`)
  assert.equal(out.x1, 140, `expected shifted x=140, got ${out.x1}`)
  assert.equal(out.y2, out.canvasY2, `patch y (${out.y2}) must follow Shadow DOM sibling resize (${out.canvasY2})`)
  assert.equal(out.y2, 90, `expected shifted y=90, got ${out.y2}`)
})

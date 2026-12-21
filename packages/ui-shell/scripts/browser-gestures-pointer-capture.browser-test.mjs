// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: bindPageGestures and bindBandGestures release pointer capture
// when a drag ends via mouse button chord (pointermove with buttons & 1 === 0) or on cleanup unmount.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const alias = { '@chariox/kernel-transport': src('../../kernel-transport/src') }
const [pageBundle, bandBundle] = await Promise.all([
  build({
    entryPoints: [src('../src/kernel-browser/page-gestures.ts')],
    alias, bundle: true, format: 'iife', globalName: 'PageGestures', write: false,
  }),
  build({
    entryPoints: [src('../src/kernel-browser/band-gestures.ts')],
    alias, bundle: true, format: 'iife', globalName: 'BandGestures', write: false,
  }),
])

test('MP-08/MP-10 Row 1449: bindPageGestures and bindBandGestures release pointer capture on mouse-chord finish and cleanup', async t => {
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
      body: '<!doctype html><style>*{margin:0}canvas{display:block;width:400px;height:200px}</style><canvas id="page" width="400" height="200"></canvas><canvas id="band" width="400" height="80" style="height:80px"></canvas>',
    })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: pageBundle.outputFiles[0].text })
  await page.addScriptTag({ content: bandBundle.outputFiles[0].text })

  await page.evaluate(() => {
    const pageCanvas = document.getElementById('page')
    const bandCanvas = document.getElementById('band')
    window.__pageEvents = []
    window.__bandEvents = []
    window.__capturedIds = { page: null, band: null }
    pageCanvas.addEventListener('pointerdown', e => { window.__capturedIds.page = e.pointerId }, { capture: true })
    bandCanvas.addEventListener('pointerdown', e => { window.__capturedIds.band = e.pointerId }, { capture: true })
    window.__unbindPage = PageGestures.bindPageGestures(pageCanvas, e => window.__pageEvents.push(e), () => ({ width: 400, height: 200 }), true)
    window.__unbindBand = BandGestures.bindBandGestures(bandCanvas, e => window.__bandEvents.push(e), () => ({ width: 400, height: 80 }), true, () => {})
  })

  // 1. Page gestures: mouse button chord release (left down -> right down -> move -> left up while right still held).
  await page.mouse.move(50, 50)
  await page.mouse.down({ button: 'left' })
  const pageCapturedDuringDrag = await page.evaluate(() => document.getElementById('page').hasPointerCapture(window.__capturedIds.page))
  await page.mouse.down({ button: 'right' })
  await page.mouse.move(120, 50)
  await page.mouse.up({ button: 'left' })
  const pageAfterChord = await page.evaluate(() => ({
    captured: document.getElementById('page').hasPointerCapture(window.__capturedIds.page),
    drags: window.__pageEvents.filter(e => e.kind === 'drag').length,
  }))
  await page.mouse.up({ button: 'right' })

  // 1b. Page gestures: short non-drag mouse chord release (below 5 px threshold) also releases capture.
  await page.mouse.move(70, 70)
  await page.mouse.down({ button: 'left' })
  await page.mouse.down({ button: 'right' })
  await page.mouse.up({ button: 'left' })
  const pageAfterShortChord = await page.evaluate(() => ({
    captured: document.getElementById('page').hasPointerCapture(window.__capturedIds.page),
    drags: window.__pageEvents.filter(e => e.kind === 'drag').length,
  }))
  await page.mouse.up({ button: 'right' })

  // 2. Page gestures: cleanup unmount mid-drag releases capture.
  await page.mouse.move(60, 60)
  await page.mouse.down({ button: 'left' })
  const pageAfterUnbind = await page.evaluate(() => {
    const before = document.getElementById('page').hasPointerCapture(window.__capturedIds.page)
    window.__unbindPage()
    return { before, after: document.getElementById('page').hasPointerCapture(window.__capturedIds.page) }
  })
  await page.mouse.up({ button: 'left' })

  // 3. Band gestures: mouse button chord release on tab strip (y < 41).
  await page.mouse.move(50, 220)
  await page.mouse.down({ button: 'left' })
  const bandCapturedDuringDrag = await page.evaluate(() => document.getElementById('band').hasPointerCapture(window.__capturedIds.band))
  await page.mouse.down({ button: 'right' })
  await page.mouse.move(130, 220)
  await page.mouse.up({ button: 'left' })
  const bandAfterChord = await page.evaluate(() => ({
    captured: document.getElementById('band').hasPointerCapture(window.__capturedIds.band),
    drags: window.__bandEvents.filter(e => e.kind === 'drag').length,
  }))
  await page.mouse.up({ button: 'right' })

  // 4. Band gestures: cleanup unmount mid-drag releases capture.
  await page.mouse.move(60, 220)
  await page.mouse.down({ button: 'left' })
  const bandAfterUnbind = await page.evaluate(() => {
    const before = document.getElementById('band').hasPointerCapture(window.__capturedIds.band)
    window.__unbindBand()
    return { before, after: document.getElementById('band').hasPointerCapture(window.__capturedIds.band) }
  })
  await page.mouse.up({ button: 'left' })

  assert.equal(pageCapturedDuringDrag, true, 'page canvas should capture pointer on primary down')
  assert.deepEqual(pageAfterChord, { captured: false, drags: 1 }, 'page canvas must release capture when mouse chord finishes drag')
  assert.deepEqual(pageAfterShortChord, { captured: false, drags: 1 }, 'page canvas must release capture on short non-drag mouse chord')
  assert.deepEqual(pageAfterUnbind, { before: true, after: false }, 'page canvas must release capture on cleanup unmount')
  assert.equal(bandCapturedDuringDrag, true, 'band canvas should capture pointer on strip primary down')
  assert.deepEqual(bandAfterChord, { captured: false, drags: 1 }, 'band canvas must release capture when mouse chord finishes drag')
  assert.deepEqual(bandAfterUnbind, { before: true, after: false }, 'band canvas must release capture on cleanup unmount')
})

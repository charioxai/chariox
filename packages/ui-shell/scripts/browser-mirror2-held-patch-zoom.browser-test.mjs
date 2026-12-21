// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: held region snapshots honor CSS html zoom, ancestor overflow clips,
// and scroll tracking (both composited patches and direct-video clip handoffs), and <video> with
// object-fit: scale-down promotes to a root patch so downscaled streams fill the element box.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  stdin: {
    contents: `
      export * from './packages/ui-shell/src/kernel/browser-mirror2-region-surface.ts'
      export * from './packages/ui-shell/src/kernel/browser-mirror2-region-composite.ts'
    `,
    resolveDir: src('../../..'),
    loader: 'ts',
  },
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Surf', write: false,
})

test('MP-08/MP-10 Row 1449: held patches track html zoom, clip, and scroll; scale-down video promotes', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHARIOX_BROWSER_TEST_CHROME || process.env.CHROMIUM_EXECUTABLE || '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 900, height: 700 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><iframe id="mirror" style="width:860px;height:660px;border:0"></iframe>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  // Case 1: Composited held snapshot under html { zoom: 1.5 } + ancestor overflow clip.
  const case1 = await page.evaluate(async () => {
    const mirror = document.getElementById('mirror')
    const doc = mirror.contentDocument
    doc.documentElement.style.cssText = 'zoom: 1.5;'
    doc.body.style.cssText = 'margin: 0; padding: 20px; height: 1200px;'
    doc.body.innerHTML = `
      <div style="height: 120px;"></div>
      <div id="clip" style="width: 100px; height: 60px; overflow: hidden; margin-left: 16px;">
        <canvas id="c" width="120" height="80" style="display: block; width: 120px; height: 80px;"></canvas>
      </div>
    `
    doc.defaultView.scrollTo(0, 90)
    const canvas = doc.getElementById('c')
    const targetRect = canvas.getBoundingClientRect()
    const size = Surf.compositedSize(canvas, [120, 80], document)
    const surface = await Surf.openMirror2RegionSurface(canvas, size, document, () => () => {}, undefined, true)
    const srcCanvas = document.createElement('canvas')
    srcCanvas.width = size[0]; srcCanvas.height = size[1]
    const ctx = srcCanvas.getContext('2d')
    ctx.fillStyle = '#0a84ff'; ctx.fillRect(0, 0, size[0], size[1])
    surface.present(srcCanvas, { x: 0, y: 0, width: size[0], height: size[1], scale: 1 }, {
      snapshot: c => { c.fillStyle = '#0a84ff'; c.fillRect(0, 0, size[0], size[1]); return true },
    })

    const live = doc.querySelector('[data-chariox-region-video]')
    const liveRect = live.getBoundingClientRect()
    const liveClip = live.style.getPropertyValue('clip-path')

    surface.close()
    const held = doc.querySelector('[data-chariox-region-held]')
    const heldRect = held?.getBoundingClientRect() ?? null
    const heldClip = held?.style.getPropertyValue('clip-path') ?? ''
    Surf.releasePatch(canvas)
    return {
      target: { x: targetRect.x, y: targetRect.y, w: targetRect.width, h: targetRect.height },
      live: { x: liveRect.x, y: liveRect.y, w: liveRect.width, h: liveRect.height, clip: liveClip },
      held: heldRect ? { x: heldRect.x, y: heldRect.y, w: heldRect.width, h: heldRect.height, clip: heldClip } : null,
    }
  })

  assert.ok(case1.held, 'composited close() should create a held snapshot')
  assert.ok(Math.abs(case1.live.w - case1.target.w) <= 1.5, `live width mismatch: ${JSON.stringify(case1)}`)
  assert.ok(Math.abs(case1.held.w - case1.target.w) <= 1.5, `held width should match zoomed target (${case1.target.w}), got ${case1.held.w}`)
  assert.ok(Math.abs(case1.held.h - case1.target.h) <= 1.5, `held height should match zoomed target (${case1.target.h}), got ${case1.held.h}`)
  assert.ok(Math.abs(case1.held.x - case1.target.x) <= 1.5, `held x should match zoomed target (${case1.target.x}), got ${case1.held.x}`)
  assert.ok(Math.abs(case1.held.y - case1.target.y) <= 1.5, `held y should match zoomed target (${case1.target.y}), got ${case1.held.y}`)
  assert.equal(case1.held.clip, case1.live.clip, `held clip-path should match live zoomed clip-path`)

  // Case 2: holdDirectVideo (uncomposited <video> transitioning to clipped offset surface) honors zoom, clip, and scroll tracking.
  const case2 = await page.evaluate(async () => {
    const mirror = document.getElementById('mirror')
    const doc = mirror.contentDocument
    doc.documentElement.style.cssText = 'zoom: 1.25;'
    doc.body.style.cssText = 'margin: 0; padding: 12px;'
    doc.body.innerHTML = `
      <div id="scroller" style="width: 220px; height: 140px; overflow-y: auto; overflow-x: hidden;">
        <div style="height: 20px;"></div>
        <video id="v" style="display: block; width: 200px; height: 120px;"></video>
        <div style="height: 400px;"></div>
      </div>
    `
    const scroller = doc.getElementById('scroller')
    const videoEl = doc.getElementById('v')
    const beforeRect = videoEl.getBoundingClientRect()
    const surface = await Surf.openMirror2RegionSurface(videoEl, [200, 120], document, () => () => {}, undefined, false)
    void surface.failed.catch(() => {})
    const fullSrc = document.createElement('canvas')
    fullSrc.width = 200; fullSrc.height = 120
    fullSrc.getContext('2d').fillStyle = '#34c759'
    fullSrc.getContext('2d').fillRect(0, 0, 200, 120)
    surface.present(fullSrc, { x: 0, y: 0, width: 200, height: 120, scale: 1 }, {
      snapshot: c => { c.fillStyle = '#34c759'; c.fillRect(0, 0, 200, 120); return true },
    })

    // Trigger clipped-video handoff (holdDirectVideo = true -> close()).
    const clipSrc = document.createElement('canvas')
    clipSrc.width = 200; clipSrc.height = 100
    surface.present(clipSrc, { x: 0, y: 20, width: 200, height: 100, scale: 1 })

    const held = doc.querySelector('[data-chariox-region-held]')
    const heldBefore = held?.getBoundingClientRect() ?? null
    const clipBefore = held?.style.getPropertyValue('clip-path') ?? ''

    // Scroll the ancestor container while the direct-video held snapshot is visible.
    scroller.scrollTop = 48
    await new Promise(r => doc.defaultView.requestAnimationFrame(() => doc.defaultView.requestAnimationFrame(r)))
    const afterRect = videoEl.getBoundingClientRect()
    const heldAfter = held?.isConnected ? held.getBoundingClientRect() : null
    const clipAfter = held?.style.getPropertyValue('clip-path') ?? ''

    // Scrolling completely past the clip container must release the held snapshot cleanly.
    scroller.scrollTop = 300
    await new Promise(r => doc.defaultView.requestAnimationFrame(() => doc.defaultView.requestAnimationFrame(r)))
    const connectedAfterHidden = Boolean(held?.isConnected)
    Surf.releasePatch(videoEl)
    return {
      before: { x: beforeRect.x, y: beforeRect.y, w: beforeRect.width, h: beforeRect.height },
      heldBefore: heldBefore ? { x: heldBefore.x, y: heldBefore.y, w: heldBefore.width, h: heldBefore.height, clip: clipBefore } : null,
      after: { x: afterRect.x, y: afterRect.y, w: afterRect.width, h: afterRect.height },
      heldAfter: heldAfter ? { x: heldAfter.x, y: heldAfter.y, w: heldAfter.width, h: heldAfter.height, clip: clipAfter } : null,
      connectedAfterHidden,
    }
  })

  assert.ok(case2.heldBefore, 'clipped direct-video handoff should create a held snapshot')
  assert.ok(Math.abs(case2.heldBefore.w - case2.before.w) <= 1.5, `direct-video held width should match zoomed video (${case2.before.w}), got ${case2.heldBefore.w}`)
  assert.ok(Math.abs(case2.heldBefore.y - case2.before.y) <= 1.5, `direct-video held y should match zoomed video (${case2.before.y}), got ${case2.heldBefore.y}`)
  assert.ok(case2.heldAfter, 'direct-video held snapshot should remain visible while partially scrolled')
  assert.ok(Math.abs(case2.heldAfter.y - case2.after.y) <= 1.5, `direct-video held snapshot should track scroll (expected y=${case2.after.y}, got ${case2.heldAfter.y})`)
  assert.ok(case2.heldAfter.clip.startsWith('inset('), `direct-video held snapshot should clip to overflow container after scroll, got ${JSON.stringify(case2.heldAfter.clip)}`)
  assert.equal(case2.connectedAfterHidden, false, 'direct-video held snapshot should release once scrolled completely out of clip container')

  // Case 3: object-fit: scale-down promotes <video> to root patch, while object-fit: contain stays direct.
  const case3 = await page.evaluate(() => {
    const mirror = document.getElementById('mirror')
    const doc = mirror.contentDocument
    doc.documentElement.style.cssText = ''
    doc.body.style.cssText = 'margin: 0;'
    doc.body.innerHTML = `
      <video id="vScaleDown" style="display: block; width: 300px; height: 200px; object-fit: scale-down;"></video>
      <video id="vContain" style="display: block; width: 300px; height: 200px; object-fit: contain;"></video>
    `
    return {
      scaleDown: Surf.compositedSize(doc.getElementById('vScaleDown'), [300, 200], document) ?? null,
      contain: Surf.compositedSize(doc.getElementById('vContain'), [300, 200], document) ?? null,
    }
  })

  assert.deepEqual(case3.scaleDown, [300, 200], 'object-fit: scale-down <video> must promote to root patch')
  assert.equal(case3.contain, null, 'object-fit: contain <video> should stay direct')
})

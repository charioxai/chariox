// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: retiring an off-screen/clipped overlay region must not encode a JPEG still or call
// showPopover(), and scrolling an in-flow overlay or held still in the top layer must not
// rewrite unchanged document-space left/top or force synchronous layout via getBoundingClientRect().
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-region-surface.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'RegionSurface', write: false,
})

test('Row 1449: openMirror2RegionSurface skips off-screen held popovers and avoids scroll layout thrash', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({
      contentType: 'text/html',
      body: '<!doctype html><style>html,body{margin:0;height:3000px}#c1{position:absolute;left:50px;top:300px;width:100px;height:80px}#c2{position:absolute;left:200px;top:300px;width:100px;height:80px}#fixed{position:fixed;left:400px;top:40px;width:80px;height:60px}</style><body><canvas id="c1" width="100" height="80"></canvas><canvas id="c2" width="100" height="80"></canvas><canvas id="fixed" width="80" height="60"></canvas></body>',
    })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const makeFrame = (w, h) => {
      const c = document.createElement('canvas')
      c.width = w; c.height = h
      const ctx = c.getContext('2d')
      ctx.fillStyle = '#0a84ff'
      ctx.fillRect(0, 0, w, h)
      return c
    }
    const raf = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))

    // --- Case 1: Off-screen retirement must NOT call toDataURL() or showPopover() ---
    const c1 = document.getElementById('c1')
    const s1 = await RegionSurface.openMirror2RegionSurface(c1, [100, 80], document, () => () => {}, undefined, true)
    const f1 = makeFrame(100, 80)
    s1.present(f1, { x: 0, y: 0, width: 100, height: 80, scale: 1 }, { sequence: 1, stream: 1, snapshot: ctx => { ctx.drawImage(f1, 0, 0); return true } })

    // Scroll c1 completely above the viewport (y = 300 - 500 = -200, bottom = -120)
    window.scrollTo(0, 500)
    await raf()

    let offscreenShowPopovers = 0
    let offscreenToDataUrls = 0
    const origShowPopover = HTMLElement.prototype.showPopover
    const origToDataURL = HTMLCanvasElement.prototype.toDataURL
    HTMLElement.prototype.showPopover = function (...args) { offscreenShowPopovers++; return origShowPopover.apply(this, args) }
    HTMLCanvasElement.prototype.toDataURL = function (...args) { offscreenToDataUrls++; return origToDataURL.apply(this, args) }
    s1.close()
    HTMLElement.prototype.showPopover = origShowPopover
    HTMLCanvasElement.prototype.toDataURL = origToDataURL
    const offscreenHeldCount = document.querySelectorAll('[data-chariox-region-held]').length

    // --- Case 2: Live in-flow overlay scroll must NOT rewrite left/top or force video.getBoundingClientRect() ---
    window.scrollTo(0, 0)
    await raf()
    const c2 = document.getElementById('c2')
    const s2 = await RegionSurface.openMirror2RegionSurface(c2, [100, 80], document, () => () => {}, undefined, true)
    const f2 = makeFrame(100, 80)
    s2.present(f2, { x: 0, y: 0, width: 100, height: 80, scale: 1 }, { sequence: 1, stream: 1, snapshot: ctx => { ctx.drawImage(f2, 0, 0); return true } })
    const videoEl = document.querySelector('video[data-chariox-region-video]')

    let liveVideoRectCalls = 0
    let liveVideoPosWrites = 0
    const origVideoRect = videoEl.getBoundingClientRect.bind(videoEl)
    const origVideoSetProp = videoEl.style.setProperty.bind(videoEl.style)
    videoEl.getBoundingClientRect = () => { liveVideoRectCalls++; return origVideoRect() }
    videoEl.style.setProperty = (k, v, p) => {
      if (k === 'left' || k === 'top') liveVideoPosWrites++
      return origVideoSetProp(k, v, p)
    }

    for (let y = 10; y <= 100; y += 10) {
      window.scrollTo(0, y)
      window.dispatchEvent(new Event('scroll'))
      document.dispatchEvent(new Event('scroll'))
    }
    await raf()
    const liveAlignY = Math.abs(origVideoRect().y - c2.getBoundingClientRect().y)
    const liveAlignX = Math.abs(origVideoRect().x - c2.getBoundingClientRect().x)

    // --- Case 3: Visible held still stays aligned on scroll without forced layout or style thrash ---
    s2.close()
    const heldEl = document.querySelector('img[data-chariox-region-held]')
    let heldAlignBeforeScroll = Infinity
    let heldRectCalls = 0
    let heldPosWrites = 0
    let heldAlignAfterScroll = Infinity
    let heldOpen = false
    if (heldEl) {
      heldOpen = heldEl.matches(':popover-open')
      const origHeldRect = heldEl.getBoundingClientRect.bind(heldEl)
      const origHeldSetProp = heldEl.style.setProperty.bind(heldEl.style)
      heldAlignBeforeScroll = Math.abs(origHeldRect().y - c2.getBoundingClientRect().y)
      heldEl.getBoundingClientRect = () => { heldRectCalls++; return origHeldRect() }
      heldEl.style.setProperty = (k, v, p) => {
        if (k === 'left' || k === 'top') heldPosWrites++
        return origHeldSetProp(k, v, p)
      }
      for (let y = 110; y <= 200; y += 10) {
        window.scrollTo(0, y)
        document.dispatchEvent(new Event('scroll'))
      }
      await raf()
      heldAlignAfterScroll = Math.abs(origHeldRect().y - c2.getBoundingClientRect().y)
    }

    // --- Case 4: position:fixed overlay STILL tracks viewport position across scroll ---
    const fixed = document.getElementById('fixed')
    const sFixed = await RegionSurface.openMirror2RegionSurface(fixed, [80, 60], document, () => () => {}, undefined, true)
    const fFixed = makeFrame(80, 60)
    sFixed.present(fFixed, { x: 0, y: 0, width: 80, height: 60, scale: 1 }, { sequence: 1, stream: 1 })
    const fixedVideo = document.querySelector('video[data-chariox-region-video]')
    window.scrollTo(0, 320)
    document.dispatchEvent(new Event('scroll'))
    await raf()
    const fixedAlignY = Math.abs(fixedVideo.getBoundingClientRect().y - fixed.getBoundingClientRect().y)
    sFixed.close()

    return {
      offscreenShowPopovers,
      offscreenToDataUrls,
      offscreenHeldCount,
      liveVideoRectCalls,
      liveVideoPosWrites,
      liveAlignX,
      liveAlignY,
      hasHeld: !!heldEl,
      heldOpen,
      heldAlignBeforeScroll,
      heldRectCalls,
      heldPosWrites,
      heldAlignAfterScroll,
      fixedAlignY,
    }
  })

  assert.equal(out.offscreenShowPopovers, 0, `expected 0 showPopover() on off-screen close, got ${JSON.stringify(out)}`)
  assert.equal(out.offscreenToDataUrls, 0, `expected 0 toDataURL() on off-screen close, got ${JSON.stringify(out)}`)
  assert.equal(out.offscreenHeldCount, 0, `expected 0 held nodes for off-screen close, got ${JSON.stringify(out)}`)
  assert.equal(out.liveVideoRectCalls, 0, `expected 0 forced video.getBoundingClientRect() during in-flow scroll, got ${JSON.stringify(out)}`)
  assert.equal(out.liveVideoPosWrites, 0, `expected 0 redundant left/top writes during in-flow scroll, got ${JSON.stringify(out)}`)
  assert.ok(out.liveAlignX < 0.5 && out.liveAlignY < 0.5, `live overlay drifted on scroll: ${JSON.stringify(out)}`)
  assert.equal(out.hasHeld, true, `expected held still for on-viewport close: ${JSON.stringify(out)}`)
  assert.equal(out.heldOpen, true, `expected held still in top layer: ${JSON.stringify(out)}`)
  assert.ok(out.heldAlignBeforeScroll < 0.5, `held still misaligned on creation: ${JSON.stringify(out)}`)
  assert.equal(out.heldRectCalls, 0, `expected 0 forced held.getBoundingClientRect() during in-flow scroll, got ${JSON.stringify(out)}`)
  assert.equal(out.heldPosWrites, 0, `expected 0 redundant held left/top writes during in-flow scroll, got ${JSON.stringify(out)}`)
  assert.ok(out.heldAlignAfterScroll < 0.5, `held still drifted on scroll: ${JSON.stringify(out)}`)
  assert.ok(out.fixedAlignY < 0.5, `position:fixed overlay failed to follow scroll: ${JSON.stringify(out)}`)
})

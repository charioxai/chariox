// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: wheel events over overlay scrollbar thumbs forward to the active
// scroller (including body-scrolling apps where html has overflow:hidden and body has overflow:auto)
// and re-attaching or disposing mid-drag clears drag capture cleanly.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel-browser/mirror-scroll-thumbs.ts')],
  bundle: true, format: 'iife', globalName: 'ThumbsMod', write: false,
})

test('MP-08/MP-10 Row 1449: overlay scroll thumb wheel forwards to body scroller and attach() clears mid-drag state', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>body{margin:0}#host{position:relative;width:500px;height:300px}</style><div id="host"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const host = document.getElementById('host')
    const makeFrame = bodyCss => {
      const frame = document.createElement('iframe')
      frame.style.cssText = 'width:500px;height:300px;border:0;display:block'
      host.appendChild(frame)
      const doc = frame.contentDocument
      doc.open()
      doc.write(`<!doctype html><html><head><style>html{margin:0;height:100%;overflow:hidden}body{margin:0;height:100%;${bodyCss}}</style></head><body><div style="width:1600px;height:2400px">body scroller</div></body></html>`)
      doc.close()
      return frame
    }

    const frame1 = makeFrame('overflow:auto')
    const thumbs = ThumbsMod.createMirrorScrollThumbs(host)
    thumbs.place({ left: 0, top: 0, width: 500, height: 300 })
    thumbs.attach(frame1)
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))

    const thumbY = host.querySelector('.kernel-browser-scroll-thumb[data-axis="y"]')
    const thumbX = host.querySelector('.kernel-browser-scroll-thumb[data-axis="x"]')

    // 1. Track which element receives the forwarded WheelEvent (must be body, not html!).
    const body1 = frame1.contentDocument.body
    const receivedTargets = []
    frame1.contentDocument.addEventListener('wheel', ev => { receivedTargets.push(ev.target.localName) }, { capture: true })

    // Vertical wheel over Y thumb -> must scroll body1.scrollTop (fallback path) and dispatch on body.
    thumbY.dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true, deltaY: 120, deltaMode: 0, clientX: 495, clientY: 50 }))
    const bodyScrollTopAfterY = body1.scrollTop

    // Horizontal shift+wheel over X thumb -> must scroll body1.scrollLeft and dispatch on body.
    thumbX.dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true, deltaY: 80, shiftKey: true, deltaMode: 0, clientX: 50, clientY: 295 }))
    const bodyScrollLeftAfterX = body1.scrollLeft

    // 2. If attach() swaps frames mid-drag (no pointerup on frame1), wheel on frame2 MUST NOT stay frozen by stale dragging state.
    thumbY.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true, button: 0, pointerId: 1, clientX: 495, clientY: 50 }))
    const frame2 = makeFrame('overflow-y:auto;overflow-x:hidden')
    thumbs.attach(frame2)
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
    const body2 = frame2.contentDocument.body
    thumbY.dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true, deltaY: 100, deltaMode: 0, clientX: 495, clientY: 50 }))
    const body2ScrollTopAfterSwap = body2.scrollTop

    thumbs.dispose()
    frame1.remove()
    frame2.remove()
    return {
      receivedTargets,
      bodyScrollTopAfterY,
      bodyScrollLeftAfterX,
      body2ScrollTopAfterSwap,
    }
  })

  assert.deepEqual(out.receivedTargets, ['body', 'body'], `forwarded wheel must target body scroller (got ${JSON.stringify(out.receivedTargets)})`)
  assert.ok(out.bodyScrollTopAfterY >= 119, `wheel over Y thumb must scroll body.scrollTop (got ${out.bodyScrollTopAfterY})`)
  assert.ok(out.bodyScrollLeftAfterX >= 79, `shift+wheel over X thumb must scroll body.scrollLeft (got ${out.bodyScrollLeftAfterX})`)
  assert.ok(out.body2ScrollTopAfterSwap >= 99, `attach() mid-drag must clear dragging lock so wheel works on new frame (got ${out.body2ScrollTopAfterSwap})`)
})

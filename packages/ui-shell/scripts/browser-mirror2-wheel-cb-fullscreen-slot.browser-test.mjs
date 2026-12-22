// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: Mirror2Wheel honors CSS will-change token boundaries, will-change:contain,
// display:contents non-containing wrappers, top-layer (:modal/:fullscreen) scroll boundaries, and slotted iframe chaining.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-wheel.ts')],
  bundle: true, format: 'iife', globalName: 'WheelMod', write: false,
})

test('MP-08/MP-10 Row 1449: wheel chaining honors will-change tokens, display:contents, top-layer boundaries, and slotted iframes', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>body{margin:0;height:2400px}</style><div id="root"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const root = document.getElementById('root')
    root.innerHTML = `
      <div id="wOrigin" style="width:200px;height:100px;overflow:auto;will-change:transform-origin">
        <div style="height:600px"><div id="fOrigin" style="position:fixed;left:10px;top:10px;width:50px;height:50px"></div></div>
      </div>
      <div id="wContain" style="width:200px;height:100px;overflow:auto;will-change:contain">
        <div style="height:600px"><div id="fContain" style="position:fixed;left:10px;top:10px;width:50px;height:50px"></div></div>
      </div>
      <div id="wContents" style="width:200px;height:100px;overflow:auto;display:contents;transform:translateZ(0)">
        <div style="height:600px"><div id="fContents" style="position:fixed;left:10px;top:10px;width:50px;height:50px"></div></div>
      </div>
      <div id="modalOuter" style="width:200px;height:100px;overflow:auto;transform:translateZ(0)">
        <div style="height:600px"></div>
        <dialog id="dlg" style="width:200px;height:120px;overflow:visible">
          <div id="dlgFixed" style="position:fixed;left:20px;top:20px;width:80px;height:40px"></div>
        </dialog>
      </div>
      <div id="slotHost">
        <iframe id="slottedFrame" style="width:200px;height:100px;border:0"></iframe>
      </div>
    `
    const sr = document.getElementById('slotHost').attachShadow({ mode: 'open' })
    sr.innerHTML = '<div id="shadowScroller" style="width:220px;height:120px;overflow:auto"><div style="height:600px"><slot></slot></div></div>'
    const slottedFrame = document.getElementById('slottedFrame')
    await new Promise(resolve => {
      slottedFrame.addEventListener('load', resolve, { once: true })
      slottedFrame.srcdoc = '<!doctype html><body style="margin:0"><div id="inside" style="height:80px">Short frame</div></body>'
    })

    const wheel = new WheelMod.Mirror2Wheel(() => 1, () => {})
    const fire = (target, dy = 40) => {
      const ev = new WheelEvent('wheel', { deltaY: dy, deltaMode: 0 })
      const res = wheel.take(ev, target, 1000, document)
      wheel.settle()
      return res
    }

    // 1. will-change: transform-origin must NOT trap position:fixed scroll; viewport scrolls instead.
    window.scrollTo(0, 0)
    const wOrigin = document.getElementById('wOrigin')
    wOrigin.scrollTop = 0
    fire(document.getElementById('fOrigin'), 40)
    const originBoxTop = wOrigin.scrollTop
    const originWinY = window.scrollY

    // 2. will-change: contain DOES trap position:fixed scroll inside wContain.
    window.scrollTo(0, 0)
    const wContain = document.getElementById('wContain')
    wContain.scrollTop = 0
    fire(document.getElementById('fContain'), 40)
    const containBoxTop = wContain.scrollTop
    const containWinY = window.scrollY

    // 3. display: contents + transform does NOT establish a containing block; viewport scrolls.
    window.scrollTo(0, 0)
    fire(document.getElementById('fContents'), 40)
    const contentsWinY = window.scrollY

    // 4. position:fixed inside showModal() <dialog> under transformed overflow:auto ancestor must NOT scroll modalOuter.
    window.scrollTo(0, 0)
    const modalOuter = document.getElementById('modalOuter')
    modalOuter.scrollTop = 0
    const dlg = document.getElementById('dlg')
    dlg.showModal()
    fire(document.getElementById('dlgFixed'), 40)
    const modalOuterTop = modalOuter.scrollTop
    dlg.close()

    // 5. Non-scrolling slotted <iframe> chains wheel into enclosing Shadow DOM #shadowScroller, not skipping to window.
    window.scrollTo(0, 0)
    const shadowScroller = sr.getElementById('shadowScroller')
    shadowScroller.scrollTop = 0
    fire(slottedFrame.contentDocument.getElementById('inside'), 40)
    const shadowScrollerTop = shadowScroller.scrollTop
    const slottedWinY = window.scrollY

    // 6. Fullscreen element under overflow:auto ancestor must not chain wheel into ancestor behind fullscreen.
    const fsOuter = document.createElement('div')
    fsOuter.style.cssText = 'width:200px;height:100px;overflow:auto'
    fsOuter.innerHTML = '<div style="height:600px"><div id="fsBox" style="width:100px;height:50px"><div id="fsInner" style="height:40px">FS</div></div></div>'
    root.append(fsOuter)
    window.__wheelFireFs = () => {
      fsOuter.scrollTop = 0
      window.scrollTo(0, 0)
      fire(document.getElementById('fsInner'), 40)
      const top = fsOuter.scrollTop
      wheel.close()
      return top
    }

    return { originBoxTop, originWinY, containBoxTop, containWinY, contentsWinY, modalOuterTop, shadowScrollerTop, slottedWinY }
  })

  // Trigger real Fullscreen API via CDP userGesture and verify wheel inside :fullscreen does not scroll fsOuter behind it.
  const cdp = await page.context().newCDPSession(page)
  const fsEnter = await cdp.send('Runtime.evaluate', {
    expression: `(async () => { const b = document.getElementById('fsBox'); await b.requestFullscreen(); return b.matches(':fullscreen'); })()`,
    awaitPromise: true,
    returnByValue: true,
    userGesture: true,
  })
  assert.equal(fsEnter.result.value, true, 'real Fullscreen API entered #fsBox')
  const fsOuterTop = await page.evaluate(() => window.__wheelFireFs())

  assert.equal(out.originBoxTop, 0, `will-change:transform-origin must not trap fixed wheel scroll, got boxTop=${out.originBoxTop}`)
  assert.ok(out.originWinY > 0, `will-change:transform-origin must chain fixed wheel to viewport, got winY=${out.originWinY}`)
  assert.ok(out.containBoxTop > 0, `will-change:contain must trap fixed wheel scroll inside container, got boxTop=${out.containBoxTop}`)
  assert.equal(out.containWinY, 0, `will-change:contain must not leak scroll to viewport, got winY=${out.containWinY}`)
  assert.ok(out.contentsWinY > 0, `display:contents wrapper must not trap fixed wheel scroll, got winY=${out.contentsWinY}`)
  assert.equal(out.modalOuterTop, 0, `position:fixed inside top-layer dialog must not scroll transformed ancestor behind modal, got modalOuterTop=${out.modalOuterTop}`)
  assert.ok(out.shadowScrollerTop > 0, `slotted iframe must chain wheel into enclosing Shadow DOM scroller, got shadowScrollerTop=${out.shadowScrollerTop}`)
  assert.equal(out.slottedWinY, 0, `slotted iframe scroll must be consumed by Shadow DOM scroller before window, got winY=${out.slottedWinY}`)
  assert.equal(fsOuterTop, 0, `wheel inside :fullscreen element must not chain into overflow:auto ancestor behind it, got fsOuterTop=${fsOuterTop}`)
})

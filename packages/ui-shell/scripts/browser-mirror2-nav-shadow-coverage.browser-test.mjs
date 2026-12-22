// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: mirrorContentCoverage and hasVisibleMirrorContent pierce Shadow DOM shells,
// honor opacity:0 across shadow boundaries, and match composed slotted hits so Shadow DOM apps present immediately.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-navigation.ts')],
  bundle: true, format: 'iife', globalName: 'Nav', write: false,
})

test('MP-08/MP-10 Row 1449: Shadow DOM app shells report real coverage, respect host opacity:0, and present without 2s sparse hold', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><div id="host" style="width:800px;height:600px;position:relative"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const makeFrame = () => new Promise(resolve => {
      const f = document.createElement('iframe')
      f.style.cssText = 'width:800px;height:600px;border:0;display:block'
      f.srcdoc = '<!doctype html><html><body style="margin:0"></body></html>'
      f.addEventListener('load', () => resolve(f), { once: true })
      document.getElementById('host').append(f)
    })

    // 1. Single-level Shadow DOM app shell (transparent host, painted/text content inside shadowRoot)
    const f1 = await makeFrame()
    const d1 = f1.contentDocument
    const app1 = d1.createElement('div')
    app1.style.cssText = 'width:800px;height:560px'
    d1.body.append(app1)
    const sr1 = app1.attachShadow({ mode: 'open' })
    sr1.innerHTML = '<main style="width:800px;height:560px;background:#1e293b;color:#fff;padding:24px;box-sizing:border-box"><h1>Shadow App</h1><p>Full article content rendered inside open Shadow DOM.</p></main>'
    const cov1 = Nav.mirrorContentCoverage(d1)
    const vis1 = Nav.hasVisibleMirrorContent(d1)

    // 2. Nested Shadow DOM (<outer-app> -> <inner-feed> -> <post-card> -> <p>)
    const f2 = await makeFrame()
    const d2 = f2.contentDocument
    const outer = d2.createElement('div')
    outer.style.cssText = 'width:800px;height:560px'
    d2.body.append(outer)
    const osr = outer.attachShadow({ mode: 'open' })
    const inner = d2.createElement('div')
    inner.style.cssText = 'width:800px;height:560px'
    osr.append(inner)
    const isr = inner.attachShadow({ mode: 'open' })
    isr.innerHTML = '<article style="width:800px;height:560px;padding:16px;box-sizing:border-box">Nested shadow post body text filling the viewport</article>'
    const cov2 = Nav.mirrorContentCoverage(d2)

    // 3. Shadow host with its own painted background wrapping transparent Shadow padding div
    const f3 = await makeFrame()
    const d3 = f3.contentDocument
    const paintedHost = d3.createElement('div')
    paintedHost.style.cssText = 'width:800px;height:560px;background:#0f172a'
    d3.body.append(paintedHost)
    const psr = paintedHost.attachShadow({ mode: 'open' })
    psr.innerHTML = '<div style="width:800px;height:560px"></div>'
    const cov3 = Nav.mirrorContentCoverage(d3)

    // 4. Hidden opacity:0 Shadow host wrapping painted/text Shadow content -> MUST NOT count as visible or covered
    const f4 = await makeFrame()
    const d4 = f4.contentDocument
    const hiddenWrap = d4.createElement('div')
    hiddenWrap.style.cssText = 'width:800px;height:560px;opacity:0'
    const hiddenHost = d4.createElement('div')
    hiddenHost.style.cssText = 'width:800px;height:560px'
    hiddenWrap.append(hiddenHost)
    d4.body.append(hiddenWrap)
    const hsr = hiddenHost.attachShadow({ mode: 'open' })
    hsr.innerHTML = '<section style="width:800px;height:560px;background:#334155">Hidden shadow text</section>'
    const vis4 = Nav.hasVisibleMirrorContent(d4)
    const cov4 = Nav.mirrorContentCoverage(d4)

    // 5. Shadow card containing slotted empty overlay child (composedContains) vs light-DOM curtain occluding shadow card
    const f5 = await makeFrame()
    const d5 = f5.contentDocument
    const slotHost = d5.createElement('div')
    slotHost.style.cssText = 'width:300px;height:200px'
    const slotChild = d5.createElement('div')
    slotChild.style.cssText = 'width:300px;height:200px'
    slotHost.append(slotChild)
    d5.body.append(slotHost)
    const ssr = slotHost.attachShadow({ mode: 'open' })
    ssr.innerHTML = '<div style="width:300px;height:200px;background:#cbd5e1"><slot></slot></div>'
    const vis5Slotted = Nav.hasVisibleMirrorContent(d5)
    const curtain = d5.createElement('div')
    curtain.style.cssText = 'position:fixed;inset:0;background:#ffffff'
    d5.body.append(curtain)
    const vis5Covered = Nav.hasVisibleMirrorContent(d5)

    // 6. Viewport sample fallback (>520 hidden light nodes before an on-screen Shadow DOM section)
    const f6 = await makeFrame()
    const d6 = f6.contentDocument
    for (let i = 0; i < 540; i++) {
      const n = d6.createElement('span')
      n.style.display = 'none'
      d6.body.append(n)
    }
    const lateHost = d6.createElement('div')
    lateHost.style.cssText = 'width:800px;height:400px'
    d6.body.append(lateHost)
    const lsr = lateHost.attachShadow({ mode: 'open' })
    lsr.innerHTML = '<div style="width:800px;height:400px;background:#e2e8f0">Late shadow content</div>'
    const vis6 = Nav.hasVisibleMirrorContent(d6)

    // 7. End-to-end Mirror2Navigation.present(false) reveals Shadow DOM app shell immediately without 2s sparse hold
    const navContainer = document.createElement('div')
    navContainer.style.cssText = '--mirror-frame-width:800px;--mirror-frame-height:600px;width:800px;height:600px;position:relative'
    document.getElementById('host').append(navContainer)
    const nav = new Nav.Mirror2Navigation(navContainer)
    await nav.loaded
    const nd = nav.frame.contentDocument
    nd.body.style.margin = '0'
    const navApp = nd.createElement('div')
    navApp.style.cssText = 'width:800px;height:560px'
    nd.body.append(navApp)
    const nsr = navApp.attachShadow({ mode: 'open' })
    nsr.innerHTML = '<main style="width:800px;height:560px;background:#1e293b;color:#fff">Instant presentation</main>'
    nav.present(false)
    const navPaintedImmediate = nav.painted
    nav.close()

    return { cov1, vis1, cov2, cov3, vis4, cov4, vis5Slotted, vis5Covered, vis6, navPaintedImmediate }
  })

  assert.ok(out.cov1 >= 0.5, `Shadow DOM app shell coverage must be >= 0.5, got ${out.cov1}`)
  assert.equal(out.vis1, true, 'Shadow DOM app shell must be visible')
  assert.ok(out.cov2 >= 0.5, `Nested Shadow DOM coverage must be >= 0.5, got ${out.cov2}`)
  assert.ok(out.cov3 >= 0.5, `Painted Shadow host wrapping transparent shadow child must stay covered, got ${out.cov3}`)
  assert.equal(out.vis4, false, 'opacity:0 ancestor of Shadow host must hide Shadow DOM content')
  assert.equal(out.cov4, 0, `opacity:0 ancestor of Shadow host must have 0 coverage, got ${out.cov4}`)
  assert.equal(out.vis5Slotted, true, 'painted Shadow card filled by transparent slotted child must be visible')
  assert.equal(out.vis5Covered, false, 'white light-DOM curtain covering Shadow card must hide it')
  assert.equal(out.vis6, true, 'viewport sample fallback after >512 hidden nodes must pierce Shadow DOM')
  assert.equal(out.navPaintedImmediate, true, 'Mirror2Navigation.present(false) must paint Shadow DOM app immediately without 2s sparse hold')
})

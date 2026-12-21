// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: syncNativeScrollbarGutter() invalidates its cached key when
// viewport resizes flip @media rules or <style media="..."> conditions (sheetsChanged = false).
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-scrollbar.ts')],
  bundle: true, format: 'iife', globalName: 'ScrollMod', write: false,
})

test('MP-08/MP-10 Row 1449: syncNativeScrollbarGutter updates gutter, backdrop, and hidden state across @media resize breakpoints', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 900, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><div id="root"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const mount = (width, headHtml) => {
      const frame = document.createElement('iframe')
      frame.style.cssText = `width:${width}px;height:300px;border:0;display:block`
      document.getElementById('root').appendChild(frame)
      const doc = frame.contentDocument
      doc.open()
      doc.write(`<!doctype html><html><head><style data-chariox-native-scrollbar>${ScrollMod.nativeScrollbarStyle('none')}</style>${headHtml}</head><body style="margin:0;height:1200px">x</body></html>`)
      doc.close()
      return { frame, doc, own: doc.head.querySelector('style[data-chariox-native-scrollbar]') }
    }

    // Case 1: @media (min-width: 600px) toggles scrollbar-gutter: stable.
    const c1 = mount(500, '<style>@media (min-width: 600px) { html { scrollbar-gutter: stable; } }</style>')
    ScrollMod.syncNativeScrollbarGutter(c1.doc, true, c1.frame)
    const c1Narrow = c1.own.textContent
    c1.frame.style.width = '700px'
    void c1.frame.offsetWidth
    ScrollMod.syncNativeScrollbarGutter(c1.doc, false, c1.frame)
    const c1Wide = c1.own.textContent
    c1.frame.style.width = '500px'
    void c1.frame.offsetWidth
    ScrollMod.syncNativeScrollbarGutter(c1.doc, false, c1.frame)
    const c1Back = c1.own.textContent
    c1.frame.remove()

    // Case 2: @media (min-width: 600px) switches stable gutter from classic/skin -> thin + updates frame gutter backdrop color.
    const c2 = mount(500, '<style>html { scrollbar-gutter: stable; background-color: rgb(250, 250, 250); } @media (min-width: 600px) { html { scrollbar-width: thin; background-color: rgb(17, 34, 51); } }</style>')
    ScrollMod.syncNativeScrollbarGutter(c2.doc, true, c2.frame)
    const c2NarrowCss = c2.own.textContent
    const c2NarrowBg = c2.frame.style.backgroundImage
    const c2NarrowSize = c2.frame.style.backgroundSize
    c2.frame.style.width = '700px'
    void c2.frame.offsetWidth
    ScrollMod.syncNativeScrollbarGutter(c2.doc, false, c2.frame)
    const c2WideCss = c2.own.textContent
    const c2WideBg = c2.frame.style.backgroundImage
    const c2WideSize = c2.frame.style.backgroundSize
    c2.frame.remove()

    // Case 3: <style media="(min-width: 600px)"> sheet-level media query hides viewport scrollbars when wide.
    const c3 = mount(500, '<style media="(min-width: 600px)">html { scrollbar-width: none; }</style>')
    ScrollMod.syncNativeScrollbarGutter(c3.doc, true, c3.frame)
    const c3NarrowHidden = ScrollMod.hiddenViewportScrollbars(c3.doc)
    c3.frame.style.width = '700px'
    void c3.frame.offsetWidth
    ScrollMod.syncNativeScrollbarGutter(c3.doc, false, c3.frame)
    const c3WideHidden = ScrollMod.hiddenViewportScrollbars(c3.doc)
    c3.frame.remove()

    return {
      noneCss: ScrollMod.nativeScrollbarStyle('none'),
      skinCss: ScrollMod.nativeScrollbarStyle('skin'),
      thinCss: ScrollMod.nativeScrollbarStyle('thin'),
      c1Narrow, c1Wide, c1Back,
      c2NarrowCss, c2NarrowBg, c2NarrowSize,
      c2WideCss, c2WideBg, c2WideSize,
      c3NarrowHidden, c3WideHidden,
    }
  })

  assert.equal(out.c1Narrow, out.noneCss, 'narrow viewport has no stable gutter')
  assert.equal(out.c1Wide, out.skinCss, 'resizing across @media (min-width: 600px) must enable stable gutter with sheetsChanged=false')
  assert.equal(out.c1Back, out.noneCss, 'resizing back below 600px must clear stable gutter')
  assert.equal(out.c2NarrowCss, out.skinCss)
  assert.ok(out.c2NarrowBg.includes('rgb(250, 250, 250)'))
  assert.equal(out.c2NarrowSize, '15px 100%')
  assert.equal(out.c2WideCss, out.thinCss, 'resizing across @media must switch gutter to thin')
  assert.ok(out.c2WideBg.includes('rgb(17, 34, 51)'), `resizing across @media must update frame gutter backdrop (${out.c2WideBg})`)
  assert.equal(out.c2WideSize, '10px 100%')
  assert.deepEqual(out.c3NarrowHidden, { x: false, y: false })
  assert.deepEqual(out.c3WideHidden, { x: true, y: true }, 'sheet-level <style media> must update hiddenViewportScrollbars on resize')
})

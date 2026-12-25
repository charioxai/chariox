// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: mirror overlay scroll thumbs must move via compositor-only translate3d() without
// mutating layout-triggering top/left on scroll frames, and must not transition thumb length.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  stdin: {
    contents: `
      export { createMirrorScrollThumbs, scrollThumbGeometry } from ${JSON.stringify(src('../src/kernel-browser/mirror-scroll-thumbs.ts'))};
      export { screenshotStyles } from ${JSON.stringify(src('../src/styles/screenshot.ts'))};
    `,
    resolveDir: src('..'),
    loader: 'ts',
  },
  bundle: true, format: 'iife', globalName: 'ThumbsTest', write: false,
})

test('Row 1449: mirror overlay scroll thumbs position via translate3d without mutating top/left during scroll and omit length transitions', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>:root{--px:1px;--ms:1ms;--z-raised:10;--density-pad-block:4px}html,body{margin:0;padding:0}#host{position:relative;width:800px;height:600px}#frame{position:absolute;left:0;top:0;width:800px;height:600px;border:0}</style><body><div id="host"><iframe id="frame"></iframe></div></body>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const styleEl = document.createElement('style')
    styleEl.textContent = ThumbsTest.screenshotStyles
    document.head.append(styleEl)

    const host = document.getElementById('host')
    const frame = document.getElementById('frame')
    frame.contentDocument.open()
    frame.contentDocument.write('<!doctype html><style>html,body{margin:0;padding:0}.tall{width:2400px;height:3000px}</style><div class="tall"></div>')
    frame.contentDocument.close()

    const thumbs = ThumbsTest.createMirrorScrollThumbs(host)
    thumbs.attach(frame)
    thumbs.place({ left: 0, top: 0, width: 800, height: 600 })
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))

    const thumbY = host.querySelector('.kernel-browser-scroll-thumb[data-axis="y"]')
    const thumbX = host.querySelector('.kernel-browser-scroll-thumb[data-axis="x"]')

    const win = frame.contentWindow
    const topBefore = thumbY.style.top
    const leftBefore = thumbX.style.left
    for (const pos of [200, 400, 600, 800, 1000]) {
      win.scrollTo({ left: pos, top: pos, behavior: 'instant' })
      await new Promise(resolve => requestAnimationFrame(resolve))
    }

    const hostRect = host.getBoundingClientRect()
    const rectY = thumbY.getBoundingClientRect()
    const rectX = thumbX.getBoundingClientRect()
    const expectedY = ThumbsTest.scrollThumbGeometry({ position: win.scrollY, viewport: frame.contentDocument.scrollingElement.clientHeight, content: frame.contentDocument.scrollingElement.scrollHeight, track: 600 })
    const expectedX = ThumbsTest.scrollThumbGeometry({ position: win.scrollX, viewport: frame.contentDocument.scrollingElement.clientWidth, content: frame.contentDocument.scrollingElement.scrollWidth, track: 800 })
    const transitionY = getComputedStyle(thumbY).transitionProperty
    const transitionX = getComputedStyle(thumbX).transitionProperty
    const written = [thumbY, thumbX].map(thumb => thumb.style.transform).join('')
    const transformY = getComputedStyle(thumbY).transform
    const transformX = getComputedStyle(thumbX).transform
    const topAfter = thumbY.style.top
    const leftAfter = thumbX.style.left

    thumbs.dispose()
    return {
      topChanged: topAfter !== topBefore,
      leftChanged: leftAfter !== leftBefore,
      topAfter,
      leftAfter,
      written,
      transformY,
      transformX,
      visualOffsetY: rectY.top - hostRect.top,
      expectedOffsetY: expectedY.offset,
      visualOffsetX: rectX.left - hostRect.left,
      expectedOffsetX: expectedX.offset,
      transitionY,
      transitionX,
    }
  })

  assert.equal(out.topChanged, false, `expected style.top to stay unchanged during scroll, got ${JSON.stringify(out)}`)
  assert.equal(out.leftChanged, false, `expected style.left to stay unchanged during scroll, got ${JSON.stringify(out)}`)
  assert.equal(out.written, '', `expected no transform written into the style during scroll, got ${JSON.stringify(out)}`)
  assert.match(out.transformY, /matrix/, `expected a transform on y thumb, got ${JSON.stringify(out)}`)
  assert.match(out.transformX, /matrix/, `expected a transform on x thumb, got ${JSON.stringify(out)}`)
  assert.ok(Math.abs(out.visualOffsetY - out.expectedOffsetY) < 0.75, `y thumb visual offset mismatch: ${JSON.stringify(out)}`)
  assert.ok(Math.abs(out.visualOffsetX - out.expectedOffsetX) < 0.75, `x thumb visual offset mismatch: ${JSON.stringify(out)}`)
  assert.ok(!out.transitionY.includes('height'), `y thumb must not transition height on infinite-scroll growth: ${out.transitionY}`)
  assert.ok(!out.transitionX.includes('width'), `x thumb must not transition width on horizontal growth: ${out.transitionX}`)
})

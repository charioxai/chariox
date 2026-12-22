// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: Mirror2Wheel.scroller() must only bail out to 'native' for an independent <body>
// scroll container (!propagate && doc.body !== top), not when <body> overflow propagates to the
// viewport or in quirks mode where doc.scrollingElement === doc.body.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-wheel.ts')],
  bundle: true, format: 'iife', globalName: 'Mirror2WheelMod', write: false,
})

test('Row 1449: Mirror2Wheel handles propagated and quirks-mode body overflow while preserving independent body native handoff', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })

  const cases = [
    ['propagated', '<!doctype html><style>html{height:100%}body{margin:0;height:100%;overflow-y:auto}#t{height:3000px}</style><div id="t"></div>', 'scrolled'],
    ['propagated_ovx_hidden', '<!doctype html><style>html{height:100%}body{margin:0;height:100%;overflow-x:hidden;overflow-y:auto}#t{height:3000px}</style><div id="t"></div>', 'scrolled'],
    ['quirks', '<style>html{height:100%}body{margin:0;height:100%;overflow-y:auto}#t{height:3000px}</style><div id="t"></div>', 'scrolled'],
    ['independent_html_hidden', '<!doctype html><style>html{height:100%;overflow:hidden}body{margin:0;height:100%;overflow-y:auto}#t{height:3000px}</style><div id="t"></div>', 'native'],
    ['independent_contain', '<!doctype html><style>html{height:100%}body{margin:0;height:100%;overflow-y:auto;contain:layout}#t{height:3000px}</style><div id="t"></div>', 'native'],
  ]

  const results = {}
  for (const [name, html] of cases) {
    await page.setContent(html)
    await page.addScriptTag({ content: bundle.outputFiles[0].text })
    results[name] = await page.evaluate(() => {
      window.scrollTo(0, 0)
      const wheel = new Mirror2WheelMod.Mirror2Wheel(
        fn => requestAnimationFrame(fn),
        id => cancelAnimationFrame(id),
      )
      const target = document.getElementById('t')
      const ev = new WheelEvent('wheel', { deltaY: 120, deltaMode: 0, cancelable: true })
      const outcome = wheel.take(ev, target, 1000, document)
      wheel.settle()
      const scrollY = window.scrollY
      wheel.close()
      return { outcome, scrollY, compat: document.compatMode, top: document.scrollingElement?.tagName }
    })
  }

  for (const [name, , expected] of cases) {
    assert.equal(results[name].outcome, expected, `case ${name}: expected ${expected}, got ${JSON.stringify(results[name])}`)
    if (expected === 'scrolled') {
      assert.equal(results[name].scrollY, 120, `case ${name}: expected scrollY=120 after settle(), got ${JSON.stringify(results[name])}`)
    }
  }
})

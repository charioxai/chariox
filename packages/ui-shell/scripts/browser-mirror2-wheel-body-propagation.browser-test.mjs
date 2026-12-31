// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Rows 1449 & 2962: Mirror2Wheel handles propagated and quirks-mode body overflow on the viewport,
// follows single independent <body> scrollers (e.g. slack.com html{overflow:hidden}+body{overflow-y:auto})
// directly on document.body, and hands off to 'native' only when both <html> and <body> can scroll.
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

test('Rows 1449 & 2962: Mirror2Wheel follows propagated, quirks, and sole independent body scrollers while keeping dual-scroller native handoff', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })

  const cases = [
    ['propagated', '<!doctype html><style>html{height:100%}body{margin:0;height:100%;overflow-y:auto}#t{height:3000px}</style><div id="t"></div>', 'scrolled', 'viewport'],
    ['propagated_ovx_hidden', '<!doctype html><style>html{height:100%}body{margin:0;height:100%;overflow-x:hidden;overflow-y:auto}#t{height:3000px}</style><div id="t"></div>', 'scrolled', 'viewport'],
    ['quirks', '<style>html{height:100%}body{margin:0;height:100%;overflow-y:auto}#t{height:3000px}</style><div id="t"></div>', 'scrolled', 'viewport'],
    ['independent_html_hidden', '<!doctype html><style>html{height:100%;overflow:hidden}body{margin:0;height:100%;overflow-y:auto}#t{height:3000px}</style><div id="t"></div>', 'scrolled', 'body'],
    ['independent_contain', '<!doctype html><style>html{height:100%}body{margin:0;height:100%;overflow-y:auto;contain:layout}#t{height:3000px}</style><div id="t"></div>', 'scrolled', 'body'],
    ['independent_dual_contain', '<!doctype html><style>html{height:100%}body{margin:0;height:150%;overflow-y:auto;contain:layout}#t{height:3000px}</style><div id="t"></div>', 'native', 'none'],
    ['independent_dual_html_auto', '<!doctype html><style>html{height:100%;overflow-y:auto}body{margin:0;height:150%;overflow-y:auto}#t{height:3000px}</style><div id="t"></div>', 'native', 'none'],
  ]

  const results = {}
  for (const [name, html] of cases) {
    await page.setContent(html)
    await page.addScriptTag({ content: bundle.outputFiles[0].text })
    results[name] = await page.evaluate(() => {
      window.scrollTo(0, 0)
      document.body.scrollTop = 0
      const wheel = new Mirror2WheelMod.Mirror2Wheel(
        fn => requestAnimationFrame(fn),
        id => cancelAnimationFrame(id),
      )
      const target = document.getElementById('t')
      const ev = new WheelEvent('wheel', { deltaY: 120, deltaMode: 0, cancelable: true })
      const outcome = wheel.take(ev, target, 1000, document)
      wheel.settle()
      const scrollY = window.scrollY
      const bodyScrollTop = document.body.scrollTop
      const htmlMaxY = document.documentElement.scrollHeight - document.documentElement.clientHeight
      const bodyMaxY = document.body.scrollHeight - document.body.clientHeight
      wheel.close()
      return { outcome, scrollY, bodyScrollTop, htmlMaxY, bodyMaxY, compat: document.compatMode, top: document.scrollingElement?.tagName }
    })
  }

  for (const [name, , expected, scroller] of cases) {
    assert.equal(results[name].outcome, expected, `case ${name}: expected ${expected}, got ${JSON.stringify(results[name])}`)
    if (scroller === 'viewport') {
      assert.equal(results[name].scrollY, 120, `case ${name}: expected scrollY=120 after settle(), got ${JSON.stringify(results[name])}`)
    } else if (scroller === 'body') {
      assert.equal(results[name].bodyScrollTop, 120, `case ${name}: expected bodyScrollTop=120 after settle(), got ${JSON.stringify(results[name])}`)
      assert.equal(results[name].scrollY, 0, `case ${name}: expected viewport scrollY=0 for independent body scroller, got ${JSON.stringify(results[name])}`)
    } else {
      assert.equal(results[name].scrollY, 0, `case ${name}: expected scrollY=0 on native handoff, got ${JSON.stringify(results[name])}`)
      assert.equal(results[name].bodyScrollTop, 0, `case ${name}: expected bodyScrollTop=0 on native handoff, got ${JSON.stringify(results[name])}`)
      assert.ok(results[name].htmlMaxY > 0 && results[name].bodyMaxY > 0, `case ${name}: expected both html and body to have vertical scroll range, got ${JSON.stringify(results[name])}`)
    }
  }
})

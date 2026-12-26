// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449 (wired.com): at DPR2, CSSOM scrollHeight and clientHeight round independently to
// integers, so a scroll container's real fractional max scrollTop can exceed
// `scrollHeight - clientHeight` by up to 1 CSS px (e.g. 47.5 vs 47). Mirror2Wheel must reach
// the native fractional ceiling on wheel down and still chain to the outer document afterwards.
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

test('Row 1449: Mirror2Wheel reaches DPR2 fractional maxScrollTop above rounded scrollHeight - clientHeight and chains to outer document', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--force-device-scale-factor=2', '--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 768, height: 842 }, deviceScaleFactor: 2 })
  await page.setContent(`<!doctype html>
    <style>
      body { margin: 0; height: 2400px; }
      #modal { position: fixed; left: 40px; top: 120px; width: 600px; height: 420.5px; overflow-y: auto; }
      #inner { height: 468px; }
    </style>
    <div id="modal"><div id="inner"></div></div>`)
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const res = await page.evaluate(async () => {
    const modal = document.getElementById('modal')
    const inner = document.getElementById('inner')
    modal.scrollTop = 9999
    const nativeMax = modal.scrollTop
    modal.scrollTop = 0
    const intDiff = modal.scrollHeight - modal.clientHeight

    const wheel = new window.Mirror2WheelMod.Mirror2Wheel(fn => requestAnimationFrame(fn), id => cancelAnimationFrame(id))
    const first = wheel.take({ ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: 120 }, inner, performance.now(), document)
    await new Promise(r => setTimeout(r, 260))
    const afterFirst = modal.scrollTop
    const second = wheel.take({ ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: 120 }, inner, performance.now(), document)
    await new Promise(r => setTimeout(r, 260))
    const outerY = window.scrollY
    wheel.close()
    return { intDiff, nativeMax, first, afterFirst, second, outerY }
  })

  assert.equal(res.intDiff, 47, `fixture rounded scrollHeight - clientHeight should be 47, got ${res.intDiff}`)
  assert.equal(res.nativeMax, 47.5, `fixture native DPR2 maxScrollTop should be 47.5, got ${res.nativeMax}`)
  assert.equal(res.first, 'scrolled')
  assert.equal(res.afterFirst, 47.5, `Mirror2Wheel must reach native DPR2 ceiling 47.5 instead of integer ${res.intDiff}`)
  assert.equal(res.second, 'scrolled')
  assert.ok(res.outerY > 0, `next wheel notch must chain to outer document, got scrollY=${res.outerY}`)
})

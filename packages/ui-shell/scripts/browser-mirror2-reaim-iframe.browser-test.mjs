// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: verify aimOf() and reaim() preserve iframe padding and per-axis scale
// when re-aiming repeated elements inside a child iframe after a stale mirror epoch.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-reaim.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Reaim', write: false,
})

test('Row 1449: aimOf and reaim preserve iframe padding and non-uniform Y scale', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())

  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 2 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0;box-sizing:content-box}</style><iframe id="top" style="width:700px;height:500px;border:0"></iframe>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    const topDoc = document.querySelector('#top').contentDocument
    topDoc.open()
    topDoc.write(`<!doctype html><style>*{margin:0;box-sizing:content-box}</style>
      <iframe id="padded" style="position:absolute;left:20px;top:20px;width:240px;height:140px;border:4px solid #333;padding:28px 0 0 36px"></iframe>
      <div id="badge" style="position:absolute;left:20px;top:20px;width:44px;height:44px;background:red"></div>
      <iframe id="scaled" style="position:absolute;left:20px;top:240px;width:240px;height:160px;border:2px solid #333;padding:12px 0 0 16px;transform:scale(1, 0.5);transform-origin:0 0"></iframe>`)
    topDoc.close()

    const fill = (id, spacerHeight) => {
      const frame = topDoc.getElementById(id)
      const doc = frame.contentDocument
      doc.open()
      doc.write(`<!doctype html><style>*{margin:0}a{display:block;width:200px;height:28px}</style>
        <div style="height:${spacerHeight}px"></div>
        <a href="#a" data-target="first">Read</a>
        <a href="#b" data-target="second">Read</a>`)
      doc.close()
      return doc
    }

    const paddedDoc = fill('padded', 0)
    const paddedTarget = paddedDoc.querySelector('[data-target="first"]')
    const paddedBox = paddedTarget.getBoundingClientRect()
    // True visual screen point is (20+4+36+10 = 70, 20+4+28+10 = 62), clear of #badge (20..64, 20..64).
    // Without iframe padding, aimOf computes (34, 34), which lands on #badge and drops the reaim!
    const paddedAim = Reaim.aimOf(paddedTarget, [paddedBox.left + 10, paddedBox.top + 10], topDoc)
    const paddedResult = Reaim.reaim(topDoc, paddedAim, true)

    const scaledDoc = fill('scaled', 96)
    const scaledTarget = scaledDoc.querySelector('[data-target="second"]')
    const scaledBox = scaledTarget.getBoundingClientRect()
    // localY = 124 + 10 = 134 inside a 160px tall iframe scaled 0.5 on Y (visual height 80px, bottom at 320px).
    // Without scaleY, aimOf computes py = 240 + 136 = 376 (outside the iframe!) and reaim misses completely.
    const scaledAim = Reaim.aimOf(scaledTarget, [scaledBox.left + 18, scaledBox.top + 10], topDoc)
    const scaledResult = Reaim.reaim(topDoc, scaledAim, true)

    return {
      paddedAt: paddedAim.at.map(Math.round),
      padded: typeof paddedResult === 'string'
        ? { dropped: paddedResult }
        : { hitTarget: paddedResult.element === paddedTarget, x: Math.round(paddedResult.x), y: Math.round(paddedResult.y) },
      scaled: typeof scaledResult === 'string'
        ? { dropped: scaledResult }
        : { hitTarget: scaledResult.element === scaledTarget, x: Math.round(scaledResult.x), y: Math.round(scaledResult.y) },
    }
  })

  await page.close()
  assert.deepEqual(out, {
    paddedAt: [70, 62],
    padded: { hitTarget: true, x: 10, y: 10 },
    scaled: { hitTarget: true, x: 18, y: 10 },
  })
})

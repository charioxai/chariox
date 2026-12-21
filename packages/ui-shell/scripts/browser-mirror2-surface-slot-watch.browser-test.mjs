// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: watchOverlayMovement must observe composed assignedSlot ancestors
// so moving a Shadow DOM wrapper around a slotted canvas/composited region repositions the overlay patch.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-region-surface.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Surface', write: false,
})

test('MP-08/MP-10 Row 1449: moving Shadow DOM wrapper around slotted canvas repositions overlay patch', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0;box-sizing:border-box}</style><div id="host"><canvas id="tile" width="200" height="120" style="display:block;width:200px;height:120px"></canvas></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const host = document.getElementById('host')
    const sr = host.attachShadow({ mode: 'open' })
    sr.innerHTML = '<div id="stage" style="position:fixed;left:20px;top:30px;width:200px;height:120px"><slot></slot></div>'
    const stage = sr.getElementById('stage')
    const tile = document.getElementById('tile')
    const surface = await Surface.openMirror2RegionSurface(tile, [200, 120], document, () => () => {}, undefined, true)
    const frame = document.createElement('canvas')
    frame.width = 200; frame.height = 120
    frame.getContext('2d').fillStyle = '#09f'
    frame.getContext('2d').fillRect(0, 0, 200, 120)
    surface.present(frame, { x: 0, y: 0, width: 200, height: 120, scale: 1 })

    // Drain initial ResizeObserver + rAF before moving #stage inside the ShadowRoot.
    await new Promise(r => setTimeout(r, 150))
    const patch = document.querySelector('[data-chariox-region-video]')
    const beforeLeft = Math.round(patch.getBoundingClientRect().left)

    stage.style.left = '240px'
    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))
    await new Promise(r => setTimeout(r, 80))
    const afterLeft = Math.round(patch.getBoundingClientRect().left)
    const tileLeft = Math.round(tile.getBoundingClientRect().left)

    surface.close()
    return { beforeLeft, afterLeft, tileLeft }
  })

  assert.equal(out.beforeLeft, 20, `expected initial patch left=20, got ${out.beforeLeft}`)
  assert.equal(out.tileLeft, 240, `expected moved tile left=240, got ${out.tileLeft}`)
  assert.equal(out.afterLeft, 240, `overlay patch must follow moved Shadow DOM #stage to 240px, got ${out.afterLeft}`)
})

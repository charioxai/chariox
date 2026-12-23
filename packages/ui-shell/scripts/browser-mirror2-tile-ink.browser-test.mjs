// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: tile ink preserves asymmetric overflow-x/overflow-y longhands on clear,
// and BrowserMirror2Renderer refreshes tile paint on size ops and class/style mutations affecting
// computed position or border paddingOrigin.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const mirrorBundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Mirror', write: false,
})
const inkBundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-tile-ink.ts')],
  bundle: true, format: 'iife', globalName: 'TileInk', write: false,
})

// 1x1 green PNG (valid PNG bytes for mirror2 tile validation).
const PNG_1X1_B64 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=='

test('MP-08/MP-10 Row 1449: tile ink preserves overflow longhands and refreshes on size and class ops', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{--mirror-frame-width:800px;--mirror-frame-height:600px;width:800px;height:600px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: mirrorBundle.outputFiles[0].text })
  await page.addScriptTag({ content: inkBundle.outputFiles[0].text })

  const out = await page.evaluate(async png => {
    // 1. Direct paintTileInk: mixed-priority overflow-x / overflow-y longhands survive paint -> clear.
    const box = document.createElement('div')
    box.style.setProperty('overflow-x', 'hidden', 'important')
    box.style.setProperty('overflow-y', 'clip', '')
    document.body.append(box)
    TileInk.paintTileInk(box, { x: 0, y: 0, width: 120, height: 60 }, 'blob:fake')
    const duringInk = { ox: box.style.getPropertyValue('overflow-x'), oy: box.style.getPropertyValue('overflow-y') }
    TileInk.paintTileInk(box, { x: 0, y: 0, width: 120, height: 60 }, null)
    const afterClear = {
      ox: box.style.getPropertyValue('overflow-x'),
      oxp: box.style.getPropertyPriority('overflow-x'),
      oy: box.style.getPropertyValue('overflow-y'),
      oyp: box.style.getPropertyPriority('overflow-y'),
    }
    box.remove()

    // 2. Renderer size op transitions (in-box -> out-of-box ink -> back to in-box) and class attr mutation.
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async () => ({ accepted: true }))
    await r.ready()
    const base = {
      wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1',
      css_width: 800, css_height: 600, device_scale_factor: 1,
      scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
    }
    await r.apply({
      ...base, base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false,
      nodes: [
        { id: 'n1', kind: 'document', parent: null },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'style', parent: 'n3', css: '.rel{position:relative;border-left:10px solid transparent}' },
        { id: 'n5', kind: 'element', tag: 'body', parent: 'n2' },
        { id: 'n6', kind: 'tile', tag: 'div', parent: 'n5', size: [200, 100], attrs: { id: 'host', class: 'rel' } },
      ],
      tiles: [{ node_id: 'n6', x: 20, y: 10, width: 120, height: 60, data_base64: png }],
    })
    const doc = r.frame.contentDocument
    const win = r.frame.contentWindow
    const host = doc.getElementById('host')
    const hasInk = () => Boolean(host.querySelector(':scope > [data-chariox-region-ink]'))
    const inkLeft = () => host.querySelector(':scope > [data-chariox-region-ink]')?.style.left ?? null

    const initial = { hasInk: hasInk(), hasBg: host.style.backgroundImage.includes('blob:') }

    // Shrink box to [0, 0] via size op -> tile (20,10,120,60) is now outside box and must switch to tile ink.
    await r.apply({
      ...base, base_sequence: 1, sequence: 2, reset: false,
      ops: [{ op: 'size', id: 'n6', size: [0, 0] }],
    })
    const afterShrink = {
      hasInk: hasInk(),
      inkLeft: inkLeft(),
      overflowX: win.getComputedStyle(host).overflowX,
      pos: win.getComputedStyle(host).position,
    }

    // Remove .rel class via attr op -> computed position would drop to static and border-left drops 10px -> 0px.
    await r.apply({
      ...base, base_sequence: 2, sequence: 3, reset: false,
      ops: [{ op: 'attr', id: 'n6', name: 'class', value: null }],
    })
    const afterClassRemoved = {
      hasInk: hasInk(),
      inkLeft: inkLeft(),
      pos: win.getComputedStyle(host).position,
    }

    // Grow box back to [200, 100] via size op -> tile fits inside box again, ink must clear and bg-image must paint.
    await r.apply({
      ...base, base_sequence: 3, sequence: 4, reset: false,
      ops: [{ op: 'size', id: 'n6', size: [200, 100] }],
    })
    const afterGrow = {
      hasInk: hasInk(),
      hasBg: host.style.backgroundImage.includes('blob:'),
      overflowX: win.getComputedStyle(host).overflowX,
    }

    r.close()
    return { duringInk, afterClear, initial, afterShrink, afterClassRemoved, afterGrow }
  }, PNG_1X1_B64)

  assert.deepEqual(out.duringInk, { ox: 'visible', oy: 'visible' })
  assert.deepEqual(out.afterClear, { ox: 'hidden', oxp: 'important', oy: 'clip', oyp: '' }, `clearing tile ink must restore mixed-priority overflow-x/overflow-y (${JSON.stringify(out.afterClear)})`)
  assert.deepEqual(out.initial, { hasInk: false, hasBg: true })
  assert.deepEqual(out.afterShrink, { hasInk: true, inkLeft: '10px', overflowX: 'visible', pos: 'relative' }, `size op shrinking tile below its still must switch to tile ink (${JSON.stringify(out.afterShrink)})`)
  assert.deepEqual(out.afterClassRemoved, { hasInk: true, inkLeft: '20px', pos: 'relative' }, `removing class must keep position:relative and refresh paddingOrigin left (${JSON.stringify(out.afterClassRemoved)})`)
  assert.deepEqual(out.afterGrow, { hasInk: false, hasBg: true, overflowX: 'hidden' }, `size op growing tile to enclose still must clear ink and restore in-box bg (${JSON.stringify(out.afterGrow)})`)
})

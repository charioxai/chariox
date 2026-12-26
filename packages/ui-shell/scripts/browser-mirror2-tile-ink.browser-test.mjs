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
    const inkTransform = () => host.querySelector(':scope > [data-chariox-region-ink]')?.style.transform ?? null
    const inkVisualLeft = () => {
      const ink = host.querySelector(':scope > [data-chariox-region-ink]')
      return ink ? Math.round(ink.getBoundingClientRect().left - host.getBoundingClientRect().left) : null
    }

    const initial = { hasInk: hasInk(), hasBg: host.style.backgroundImage.includes('blob:') }

    // Shrink box to [0, 0] via size op -> tile (20,10,120,60) is now outside box and must switch to tile ink.
    await r.apply({
      ...base, base_sequence: 1, sequence: 2, reset: false,
      ops: [{ op: 'size', id: 'n6', size: [0, 0] }],
    })
    const afterShrink = {
      hasInk: hasInk(),
      inkTransform: inkTransform(),
      inkVisualLeft: inkVisualLeft(),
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
      inkTransform: inkTransform(),
      inkVisualLeft: inkVisualLeft(),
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
  assert.deepEqual(out.afterShrink, { hasInk: true, inkTransform: 'translate(10px, 10px)', inkVisualLeft: 20, overflowX: 'visible', pos: 'relative' }, `size op shrinking tile below its still must switch to tile ink (${JSON.stringify(out.afterShrink)})`)
  assert.deepEqual(out.afterClassRemoved, { hasInk: true, inkTransform: 'translate(20px, 10px)', inkVisualLeft: 20, pos: 'relative' }, `removing class must keep position:relative and refresh paddingOrigin offset (${JSON.stringify(out.afterClassRemoved)})`)
  assert.deepEqual(out.afterGrow, { hasInk: false, hasBg: true, overflowX: 'hidden' }, `size op growing tile to enclose still must clear ink and restore in-box bg (${JSON.stringify(out.afterGrow)})`)
})

test('Row 2545: moving or expanding out-of-box tile ink produces zero layout shift while preserving visual geometry and hit-testing', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 768, height: 842 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{--mirror-frame-width:768px;--mirror-frame-height:842px;width:768px;height:842px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: mirrorBundle.outputFiles[0].text })

  const out = await page.evaluate(async png => {
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async () => ({ accepted: true }))
    await r.ready()
    const base = {
      wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1',
      css_width: 768, css_height: 842, device_scale_factor: 1,
      scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
    }
    const raf = win => new Promise(resolve => win.requestAnimationFrame(() => win.requestAnimationFrame(resolve)))

    // Closed-shadow overlay host (0x0 at origin) with collapsed chat button at [708, 642, 60, 184].
    await r.apply({
      ...base, base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false,
      nodes: [
        { id: 'n1', kind: 'document', parent: null },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'style', parent: 'n3', css: 'body{margin:0}#chat{width:0;height:0}' },
        { id: 'n5', kind: 'element', tag: 'body', parent: 'n2' },
        { id: 'n6', kind: 'tile', tag: 'div', parent: 'n5', size: [0, 0], attrs: { id: 'chat' } },
      ],
      tiles: [{ node_id: 'n6', x: 708, y: 642, width: 60, height: 184, data_base64: png }],
    })
    const doc = r.frame.contentDocument
    const win = r.frame.contentWindow
    let cls = 0
    const shifts = []
    const po = new win.PerformanceObserver(list => {
      for (const entry of list.getEntries()) {
        if (!entry.hadRecentInput) { cls += entry.value; shifts.push(entry.value) }
      }
    })
    po.observe({ type: 'layout-shift', buffered: true })
    await raf(win)

    // Overlay expands leftward from [708, 642, 60, 184] to [504, 642, 264, 184] (oracle.com chat greeting).
    await r.apply({
      ...base, base_sequence: 1, sequence: 2, reset: false,
      ops: [],
      tiles: [{ node_id: 'n6', x: 504, y: 642, width: 264, height: 184, data_base64: png }],
    })
    await raf(win)
    po.disconnect()

    const host = doc.getElementById('chat')
    const ink = host.querySelector(':scope > [data-chariox-region-ink]')
    const rect = ink.getBoundingClientRect()
    const hitExpanded = doc.elementFromPoint(520, 700) === ink
    const hitOrigin = doc.elementFromPoint(10, 10) === ink
    const scrollWidth = doc.documentElement.scrollWidth

    // Also verify a right-edge host with negative tile.x creates no horizontal overflow.
    await r.apply({
      ...base, base_sequence: 2, sequence: 3, reset: false,
      ops: [{ op: 'attr', id: 'n6', name: 'style', value: 'position:fixed;left:768px;top:642px;width:0;height:0' }],
      tiles: [{ node_id: 'n6', x: -264, y: 0, width: 264, height: 184, data_base64: png }],
    })
    await raf(win)
    const rightEdgeScrollWidth = doc.documentElement.scrollWidth
    const rightEdgeRect = ink.getBoundingClientRect()
    r.close()
    return {
      cls,
      shifts,
      rect: { left: Math.round(rect.left), top: Math.round(rect.top), width: Math.round(rect.width), height: Math.round(rect.height) },
      hitExpanded,
      hitOrigin,
      scrollWidth,
      rightEdgeScrollWidth,
      rightEdgeRect: { left: Math.round(rightEdgeRect.left), top: Math.round(rightEdgeRect.top), width: Math.round(rightEdgeRect.width), height: Math.round(rightEdgeRect.height) },
    }
  }, PNG_1X1_B64)

  assert.equal(out.cls, 0, `moving/expanding tile ink must not emit layout-shift (got cls=${out.cls}, shifts=${JSON.stringify(out.shifts)})`)
  assert.deepEqual(out.rect, { left: 504, top: 642, width: 264, height: 184 })
  assert.equal(out.hitExpanded, true, 'expanded tile ink must receive pointer hits at its shifted position')
  assert.equal(out.hitOrigin, false, 'tile ink must not intercept hits at (0, 0)')
  assert.equal(out.scrollWidth, 768, 'tile ink inside viewport must not widen scrollWidth')
  assert.equal(out.rightEdgeScrollWidth, 768, 'negative-x tile ink on a right-edge host must not widen scrollWidth')
  assert.deepEqual(out.rightEdgeRect, { left: 504, top: 642, width: 264, height: 184 })
})

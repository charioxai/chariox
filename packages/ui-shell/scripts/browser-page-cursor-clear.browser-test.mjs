// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: bindPageCursor clears stale/in-flight cursor over canvas letterbox margins
// and null viewport; BrowserMirror2Renderer clears stale/in-flight frameCursor when leaving a cross-origin
// iframe region, switching regions, leaving the document, or resetting on navigation.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const alias = { '@chariox/kernel-transport': src('../../kernel-transport/src') }
const [cursorBundle, mirrorBundle] = await Promise.all([
  build({
    entryPoints: [src('../src/kernel-browser/page-cursor.ts')],
    alias, bundle: true, format: 'iife', globalName: 'PageCursor', write: false,
  }),
  build({
    entryPoints: [src('../src/kernel/browser-mirror2.ts')],
    alias, bundle: true, format: 'iife', globalName: 'Mirror2', write: false,
  }),
])

test('MP-08/MP-10 Row 1449: page cursor and mirror frame cursor clear across letterbox margins, region switches, mouseleave, and reset', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 900, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({
      contentType: 'text/html',
      body: '<!doctype html><style>*{margin:0}canvas{display:block;width:600px;height:200px}#mirror-host{position:relative;width:400px;height:260px;margin-top:20px;--mirror-frame-width:400px;--mirror-frame-height:260px}</style><canvas id="screen" width="600" height="200"></canvas><div id="mirror-host"></div>',
    })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: cursorBundle.outputFiles[0].text })
  await page.addScriptTag({ content: mirrorBundle.outputFiles[0].text })

  // Part 1: bindPageCursor over a pillarboxed canvas (600x200 box, 200x200 viewport -> painted x=[200..400], letterbox x=[0..199] & [400..599]).
  await page.evaluate(() => {
    const canvas = document.getElementById('screen')
    window.__vp = { width: 200, height: 200 }
    window.__pendingResolvers = []
    window.__unbindCursor = PageCursor.bindPageCursor(
      canvas,
      () => new Promise(resolve => window.__pendingResolvers.push(resolve)),
      () => window.__vp,
    )
  })

  // Hover painted area -> resolve as 'pointer'.
  await page.mouse.move(300, 100)
  await page.evaluate(() => { window.__pendingResolvers.shift()?.('pointer') })
  const cursorInside = await page.evaluate(() => document.getElementById('screen').style.cursor)

  // Start another read inside painted area, then move into left pillarbox (x=40) BEFORE it resolves.
  await page.mouse.move(310, 100)
  await page.mouse.move(40, 100)
  const cursorInLetterboxBeforeResolve = await page.evaluate(() => document.getElementById('screen').style.cursor)
  await page.evaluate(() => { window.__pendingResolvers.shift()?.('text') })
  const cursorInLetterboxAfterResolve = await page.evaluate(() => document.getElementById('screen').style.cursor)

  // Hover painted area again -> 'pointer', then viewport becomes null and pointer moves -> cursor clears.
  await page.mouse.move(300, 100)
  await page.evaluate(() => { window.__pendingResolvers.shift()?.('pointer') })
  await page.evaluate(() => { window.__vp = null })
  await page.mouse.move(305, 100)
  const cursorAfterNullViewport = await page.evaluate(() => document.getElementById('screen').style.cursor)

  await page.evaluate(() => { window.__unbindCursor() })

  // Part 2: BrowserMirror2Renderer.pointFrameCursor across two cross-origin iframe region surfaces, mouseleave, and packet.reset.
  await page.evaluate(async () => {
    const host = document.getElementById('mirror-host')
    const renderer = new Mirror2.BrowserMirror2Renderer(host, async () => ({ accepted: true }))
    await renderer.ready()
    window.__renderer = renderer
    window.__frameResolvers = []
    window.__surfaces = new Map()
    const opened = new Set()
    renderer.bindRegions('s', slots => {
      for (const slot of slots) {
        const key = `${slot.document_id}:${slot.region_id}`
        if (opened.has(key)) continue
        opened.add(key)
        void slot.open(new AbortController().signal).then(surface => {
          window.__surfaces.set(key, surface)
        })
      }
    }, () => false)
    renderer.frameCursor = () => new Promise(resolve => window.__frameResolvers.push(resolve))
    await renderer.apply({
      wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'doc-1',
      css_width: 400, css_height: 260, device_scale_factor: 1,
      scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
      base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false,
      nodes: [
        { id: 'n1', kind: 'document', parent: null },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'body', parent: 'n2', attrs: { style: 'margin:0;position:relative;width:400px;height:260px' } },
        { id: 'n7', kind: 'element', tag: 'p', parent: 'n4', attrs: { style: 'margin:0' } },
        { id: 'n8', kind: 'text', parent: 'n7', text: 'Page' },
        { id: 'n5', kind: 'tile', tag: 'iframe', parent: 'n4', size: [160, 160], attrs: { id: 'f1', style: 'position:absolute;left:0;top:0;width:160px;height:160px;border:0;display:block' } },
        { id: 'n6', kind: 'tile', tag: 'iframe', parent: 'n4', size: [160, 160], attrs: { id: 'f2', style: 'position:absolute;left:200px;top:0;width:160px;height:160px;border:0;display:block' } },
      ],
    })
    for (let i = 0; i < 40 && (!renderer.painted || !window.__surfaces.has('doc-1:n5') || !window.__surfaces.has('doc-1:n6')); i++) {
      await new Promise(r => setTimeout(r, 20))
    }
  })

  const coords = await page.evaluate(() => {
    const fr = window.__renderer.frame.getBoundingClientRect()
    const doc = window.__renderer.frame.contentDocument
    const r1 = doc.getElementById('f1').getBoundingClientRect()
    const r2 = doc.getElementById('f2').getBoundingClientRect()
    return {
      painted: window.__renderer.painted,
      f1: { x: fr.left + r1.left + r1.width / 2, y: fr.top + r1.top + r1.height / 2 },
      f2: { x: fr.left + r2.left + r2.width / 2, y: fr.top + r2.top + r2.height / 2 },
      outside: { x: fr.left + r2.left + r2.width / 2, y: fr.bottom + 40 },
    }
  })

  // Move over iframe region video f1.
  await page.mouse.move(coords.f1.x, coords.f1.y)
  const f1PendingCount = await page.evaluate(() => window.__frameResolvers.length)
  // Before f1's cursor RPC resolves, move onto iframe region video f2.
  await page.mouse.move(coords.f2.x, coords.f2.y)
  // Resolve f1's STALE RPC with 'pointer' — it must NOT stamp onto f2!
  await page.evaluate(async () => { window.__frameResolvers.shift()?.('pointer'); await new Promise(r => setTimeout(r, 0)) })
  const f2CursorAfterStaleF1 = await page.evaluate(() => {
    const doc = window.__renderer.frame.contentDocument
    return {
      f1: doc.getElementById('f1').contentDocument.querySelector('video').style.cursor,
      f2: doc.getElementById('f2').contentDocument.querySelector('video').style.cursor,
    }
  })

  // Resolve f2's own RPC with 'grab', then leave the mirror document directly outside.
  await page.evaluate(async () => { window.__frameResolvers.shift()?.('grab'); await new Promise(r => setTimeout(r, 0)) })
  const f2CursorActive = await page.evaluate(() => window.__renderer.frame.contentDocument.getElementById('f2').contentDocument.querySelector('video').style.cursor)
  await page.mouse.move(coords.outside.x, coords.outside.y)
  const f2CursorAfterLeave = await page.evaluate(() => window.__renderer.frame.contentDocument.getElementById('f2').contentDocument.querySelector('video').style.cursor)

  // Move back onto f1, leave RPC in flight, apply packet.reset navigation, then resolve old RPC -> must NOT stamp new document's f1.
  await page.mouse.move(coords.f1.x, coords.f1.y)
  await page.evaluate(async () => {
    await window.__renderer.apply({
      wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'doc-2',
      css_width: 400, css_height: 260, device_scale_factor: 1,
      scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
      base_sequence: null, sequence: 2, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false,
      nodes: [
        { id: 'n1', kind: 'document', parent: null },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'body', parent: 'n2', attrs: { style: 'margin:0;position:relative;width:400px;height:260px' } },
        { id: 'n7', kind: 'element', tag: 'p', parent: 'n4', attrs: { style: 'margin:0' } },
        { id: 'n8', kind: 'text', parent: 'n7', text: 'Next' },
        { id: 'n5', kind: 'tile', tag: 'iframe', parent: 'n4', size: [160, 160], attrs: { id: 'f1', style: 'position:absolute;left:0;top:0;width:160px;height:160px;border:0;display:block' } },
      ],
    })
    for (let i = 0; i < 40 && !window.__surfaces.has('doc-2:n5'); i++) await new Promise(r => setTimeout(r, 20))
    window.__frameResolvers.shift()?.('crosshair')
    await new Promise(r => setTimeout(r, 0))
  })
  const f1CursorAfterReset = await page.evaluate(() => window.__renderer.frame.contentDocument.getElementById('f1').contentDocument.querySelector('video').style.cursor)
  await page.evaluate(() => { window.__renderer.close() })

  assert.equal(cursorInside, 'pointer', 'cursor should become pointer inside painted viewport')
  assert.equal(cursorInLetterboxBeforeResolve, '', 'moving into canvas letterbox must clear stale pointer cursor')
  assert.equal(cursorInLetterboxAfterResolve, '', 'in-flight cursor RPC from painted area must not overwrite letterbox')
  assert.equal(cursorAfterNullViewport, '', 'moving when viewport is null must clear stale cursor')
  assert.ok(f1PendingCount >= 1, 'moving over cross-origin iframe f1 must request frameCursor')
  assert.equal(f2CursorAfterStaleF1.f2, 'inherit', 'stale in-flight RPC from f1 must not stamp cursor onto f2')
  assert.equal(f2CursorActive, 'grab', 'f2 own RPC should apply grab cursor')
  assert.equal(f2CursorAfterLeave, 'inherit', 'mouseleave off mirror document must reset f2 cursor to inherit')
  assert.notEqual(f1CursorAfterReset, 'crosshair', 'stale in-flight RPC from prior document must not stamp cursor after packet.reset')
})

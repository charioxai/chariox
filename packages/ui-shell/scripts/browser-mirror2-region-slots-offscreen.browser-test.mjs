// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: Mirror2RegionSlots.apply() must not synchronously measure
// compositedSize() (getBoundingClientRect + ancestor getComputedStyle) for off-screen or
// scroll-suspended regions on unrelated DOM style/class deltas, while still measuring on demand
// when a region becomes visible or resumes after scroll.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-region-slots.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'RegionSlots', write: false,
})

test('Row 1449: Mirror2RegionSlots skips compositedSize layout reads for off-screen and scroll-suspended regions on style/class deltas, and refreshes when visible/resumed', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({
      contentType: 'text/html',
      body: '<!doctype html><style>body{margin:0;height:4000px}#v-on{width:200px;height:120px;display:block}#v-off{position:absolute;top:2500px;left:0;width:240px;height:140px;display:block}</style><video id="v-on"></video><video id="v-off"></video><div id="other"></div>',
    })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const vOn = document.getElementById('v-on')
    const vOff = document.getElementById('v-off')
    const records = new Map([
      ['on', { id: 'on', kind: 'tile', tag: 'video', size: [200, 120] }],
      ['off', { id: 'off', kind: 'tile', tag: 'video', size: [240, 140] }],
    ])
    const nodes = new Map([['on', vOn], ['off', vOff]])
    const ids = new Map([[vOn, 'on'], [vOff, 'off']])

    let onRectCalls = 0
    let offRectCalls = 0
    const origOnRect = vOn.getBoundingClientRect.bind(vOn)
    const origOffRect = vOff.getBoundingClientRect.bind(vOff)
    vOn.getBoundingClientRect = () => { onRectCalls++; return origOnRect() }
    vOff.getBoundingClientRect = () => { offRectCalls++; return origOffRect() }

    const hostOwner = document.implementation.createHTMLDocument('host')
    let latestSlots = []
    const slots = new RegionSlots.Mirror2RegionSlots('sub-1', {
      owner: hostOwner,
      record: id => records.get(id),
      node: id => nodes.get(id),
      id: node => ids.get(node),
      bind: () => () => {},
    }, next => { latestSlots = next })

    slots.add('on')
    slots.add('off')
    // Let IntersectionObserver deliver initial visibility (v-on visible, v-off off-screen).
    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(r, 50))))

    const pkt = (sequence, reset, ops = []) => ({
      wire: 2, document_id: 'd1', sequence, base_sequence: reset ? 0 : sequence - 1,
      reset, device_scale_factor: 1, scroll: [0, 0], focused: null, selection: null,
      ops, resources: [], tiles: [],
    })

    slots.apply(pkt(1, true))
    onRectCalls = 0
    offRectCalls = 0

    // Simulate 10 scroll-animation deltas mutating an unrelated div's style/class (e.g. Lenis/parallax on dropbox.com).
    for (let seq = 2; seq <= 11; seq++) {
      slots.apply(pkt(seq, false, [{ op: 'attr', id: 'other', name: 'style', value: `transform:translateY(${seq}px)` }]))
    }
    const offRectCallsDuringDeltas = offRectCalls
    const onRectCallsDuringDeltas = onRectCalls

    // Now suspend v-on for scroll and deliver 5 more style deltas while scroll-suspended.
    slots.suspendForScroll(document, 120)
    const onPublishedWhileSuspended = latestSlots.some(s => s.region_id === 'on')
    onRectCalls = 0
    for (let seq = 12; seq <= 16; seq++) {
      slots.apply(pkt(seq, false, [{ op: 'attr', id: 'other', name: 'class', value: `s-${seq}` }]))
    }
    const onRectCallsWhileSuspended = onRectCalls

    // Transform v-off while still off-screen, then scroll it into view: it must refresh its composited size on becoming visible.
    vOff.style.transform = 'scale(1.5)'
    slots.apply(pkt(17, false, [{ op: 'attr', id: 'off', name: 'style', value: 'transform:scale(1.5)' }]))
    const offRectCallsAfterOffscreenStyle = offRectCalls
    window.scrollTo(0, 2400)
    await new Promise(r => setTimeout(r, 200))
    const offSlot = latestSlots.find(s => s.region_id === 'off')

    // Row 1524: a slot says whether it is the page's own video, so an animated canvas never counts as one.
    const canvas = document.createElement('canvas')
    canvas.style.cssText = 'position:absolute;top:2420px;left:400px;width:100px;height:100px'
    document.body.append(canvas)
    records.set('canvas', { id: 'canvas', kind: 'tile', tag: 'canvas', size: [100, 100] }); nodes.set('canvas', canvas); ids.set(canvas, 'canvas')
    slots.add('canvas')
    slots.apply(pkt(18, false, []))
    await new Promise(r => setTimeout(r, 200))
    const videoSlots = Object.fromEntries(latestSlots.map(s => [s.region_id, s.video]))

    slots.close()
    return {
      videoSlots,
      offRectCallsDuringDeltas,
      onRectCallsDuringDeltas,
      onRectCallsWhileSuspended,
      onPublishedWhileSuspended,
      offRectCallsAfterOffscreenStyle,
      offSlotSize: offSlot ? [...offSlot.size] : null,
      offSlotComposited: offSlot?.composited ? [...offSlot.composited] : null,
    }
  })

  assert.equal(out.offRectCallsDuringDeltas, 0, `off-screen video must not trigger getBoundingClientRect on style/class deltas (got ${out.offRectCallsDuringDeltas})`)
  assert.equal(out.onRectCallsWhileSuspended, 0, `scroll-suspended video must not trigger getBoundingClientRect on style/class deltas (got ${out.onRectCallsWhileSuspended})`)
  assert.equal(out.onPublishedWhileSuspended, true, 'non-composited <video> without controls must stay published while scrolling')
  assert.equal(out.offRectCallsAfterOffscreenStyle, 0, `off-screen style change must stay deferred until visible (got ${out.offRectCallsAfterOffscreenStyle})`)
  assert.ok(out.onRectCallsDuringDeltas > 0, 'active visible video still updates on style deltas')
  assert.deepEqual(out.offSlotComposited, [360, 210], `scaled off-screen video must measure composited size [360, 210] when scrolled into view: ${JSON.stringify(out)}`)
  assert.deepEqual(out.offSlotSize, [360, 210])
  assert.deepEqual(out.videoSlots, { off: true, canvas: false })
})

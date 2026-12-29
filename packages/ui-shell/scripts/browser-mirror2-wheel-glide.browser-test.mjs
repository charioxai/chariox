// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: an active Mirror2Wheel glide retains viewer scroll ownership across long frame stalls
// so incoming kernel packets cannot snap back, stash stale deferred scrolls, or cancel remaining wheel travel.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Mirror', write: false,
})

test('MP-08/MP-10 Row 1449: active wheel glide survives >500ms frame stall without kernel snap-back or lost travel', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 800 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{--mirror-frame-width:800px;--mirror-frame-height:800px;width:800px;height:800px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    // Allow pausing host requestAnimationFrame to deterministically simulate a >500ms frame stall mid-glide.
    const origRaf = window.requestAnimationFrame.bind(window)
    const origCancel = window.cancelAnimationFrame.bind(window)
    let paused = false
    let nextId = 1
    const queued = new Map()
    window.requestAnimationFrame = fn => {
      if (!paused) return origRaf(fn)
      const id = nextId++
      queued.set(id, fn)
      return id
    }
    window.cancelAnimationFrame = id => {
      if (queued.delete(id)) return
      origCancel(id)
    }
    const flushRaf = () => {
      paused = false
      const pending = [...queued.values()]
      queued.clear()
      for (const fn of pending) origRaf(fn)
    }

    const sent = []
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async action => {
      sent.push(action)
      return { accepted: true }
    })
    await r.ready()
    const nodes = [
      { id: 'n1', kind: 'document', parent: null },
      { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
      { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
      { id: 'n4', kind: 'element', tag: 'style', parent: 'n3', css: '*{margin:0;box-sizing:border-box}#tall{height:4000px}#box{height:200px;overflow-y:auto}#inner{height:1200px}' },
      { id: 'n5', kind: 'element', tag: 'body', parent: 'n2' },
      { id: 'n6', kind: 'element', tag: 'div', parent: 'n5', attrs: { id: 'box' } },
      { id: 'n7', kind: 'element', tag: 'div', parent: 'n6', attrs: { id: 'inner' } },
      { id: 'n8', kind: 'element', tag: 'div', parent: 'n5', attrs: { id: 'tall' } },
    ]
    await r.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 1, base_sequence: null, reset: true, css_width: 800, css_height: 800,
      device_scale_factor: 1, snapshot_complete: true, scroll: [0, 0], focused: null,
      root: 'n1', nodes, ops: [], resources: [], tiles: [],
    })
    const doc = r.frame.contentDocument
    const view = r.frame.contentWindow
    const tall = doc.getElementById('tall')
    const box = doc.getElementById('box')

    // 1. Root wheel notch glide paused mid-flight for >550ms while an earlier kernel scroll packet arrives.
    paused = true
    tall.dispatchEvent(new view.WheelEvent('wheel', { deltaY: 120, deltaMode: 0, bubbles: true, cancelable: true, clientX: 200, clientY: 400 }))
    const afterFirstSlice = view.scrollY
    await new Promise(resolve => setTimeout(resolve, 560))
    await r.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 2, base_sequence: 1, reset: false, css_width: 800, css_height: 800,
      device_scale_factor: 1, snapshot_complete: true, scroll: [0, 5], focused: null,
      ops: [{ op: 'attr', id: 'n8', name: 'data-tick', value: '1' }], resources: [], tiles: [],
    })
    const afterStalePacket = view.scrollY
    flushRaf()
    await new Promise(resolve => setTimeout(resolve, 250))
    const rootAfterGlide = view.scrollY

    // Wait out post-glide cooldown so kernel-initiated scroll still works once settled.
    await new Promise(resolve => setTimeout(resolve, 650))
    const rootAfterCooldown = view.scrollY
    await r.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 3, base_sequence: 2, reset: false, css_width: 800, css_height: 800,
      device_scale_factor: 1, snapshot_complete: true, scroll: [0, 420], focused: null,
      ops: [], resources: [], tiles: [],
    })
    const rootAfterKernelScroll = view.scrollY

    // 2. Non-root scroller (#box) wheel notch glide paused >550ms while a stale scroll op arrives.
    paused = true
    box.dispatchEvent(new view.WheelEvent('wheel', { deltaY: 120, deltaMode: 0, bubbles: true, cancelable: true, clientX: 100, clientY: 100 }))
    const boxFirstSlice = box.scrollTop
    await new Promise(resolve => setTimeout(resolve, 560))
    await r.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 4, base_sequence: 3, reset: false, css_width: 800, css_height: 800,
      device_scale_factor: 1, snapshot_complete: true, scroll: [0, 420], focused: null,
      ops: [{ op: 'scroll', id: 'n6', scroll: [0, 0] }], resources: [], tiles: [],
    })
    const boxAfterStale = box.scrollTop
    flushRaf()
    await new Promise(resolve => setTimeout(resolve, 250))
    const boxAfterGlide = box.scrollTop
    await new Promise(resolve => setTimeout(resolve, 650))
    const boxAfterCooldown = box.scrollTop

    r.close()
    return {
      afterFirstSlice, afterStalePacket, rootAfterGlide, rootAfterCooldown, rootAfterKernelScroll,
      boxFirstSlice, boxAfterStale, boxAfterGlide, boxAfterCooldown,
    }
  })

  assert.ok(out.afterFirstSlice > 0 && out.afterFirstSlice < 120, `expected glide in flight, got ${out.afterFirstSlice}`)
  assert.equal(out.afterStalePacket, out.afterFirstSlice, 'stale kernel packet during active root glide must not snap back')
  assert.equal(out.rootAfterGlide, 120, `root wheel glide must finish at 120px, got ${out.rootAfterGlide}`)
  assert.equal(out.rootAfterCooldown, 120, `deferred stale root scroll must not snap back after cooldown, got ${out.rootAfterCooldown}`)
  assert.equal(out.rootAfterKernelScroll, 420, `kernel-initiated root scroll must still apply after settle, got ${out.rootAfterKernelScroll}`)
  assert.ok(out.boxFirstSlice > 0 && out.boxFirstSlice < 120, `expected box glide in flight, got ${out.boxFirstSlice}`)
  assert.equal(out.boxAfterStale, out.boxFirstSlice, 'stale scroll op during active box glide must not snap back')
  assert.equal(out.boxAfterGlide, 120, `box wheel glide must finish at 120px, got ${out.boxAfterGlide}`)
  assert.equal(out.boxAfterCooldown, 120, `deferred stale box scroll must not snap back after cooldown, got ${out.boxAfterCooldown}`)
})

test('Row 2199: post-stall final wheel glide step is not snapped back by a kernel packet arriving before the async scroll event', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 800 }, deviceScaleFactor: 2 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{--mirror-frame-width:800px;--mirror-frame-height:800px;width:800px;height:800px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const origRaf = window.requestAnimationFrame.bind(window)
    const origCancel = window.cancelAnimationFrame.bind(window)
    let paused = false
    let nextId = 1
    const queued = new Map()
    window.requestAnimationFrame = fn => {
      if (!paused) return origRaf(fn)
      const id = nextId++
      queued.set(id, fn)
      return id
    }
    window.cancelAnimationFrame = id => {
      if (queued.delete(id)) return
      origCancel(id)
    }
    const runQueuedRafSync = () => {
      const pending = [...queued.values()]
      queued.clear()
      for (const fn of pending) fn(performance.now())
    }

    const sent = []
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async action => {
      sent.push(action)
      return { accepted: true }
    })
    await r.ready()
    const nodes = [
      { id: 'n1', kind: 'document', parent: null },
      { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
      { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
      { id: 'n4', kind: 'element', tag: 'style', parent: 'n3', css: '*{margin:0;box-sizing:border-box}#ad{height:0}#tall{height:4000px}#box{height:200px;overflow-y:auto}#inner{height:1200px}' },
      { id: 'n5', kind: 'element', tag: 'body', parent: 'n2' },
      { id: 'n9', kind: 'element', tag: 'div', parent: 'n5', attrs: { id: 'ad' } },
      { id: 'n6', kind: 'element', tag: 'div', parent: 'n5', attrs: { id: 'box' } },
      { id: 'n7', kind: 'element', tag: 'div', parent: 'n6', attrs: { id: 'inner' } },
      { id: 'n8', kind: 'element', tag: 'div', parent: 'n5', attrs: { id: 'tall' } },
    ]
    await r.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 1, base_sequence: null, reset: true, css_width: 800, css_height: 800,
      device_scale_factor: 2, snapshot_complete: true, scroll: [0, 360], focused: null,
      root: 'n1', nodes, ops: [], resources: [], tiles: [],
    })
    const doc = r.frame.contentDocument
    const view = r.frame.contentWindow
    const tall = doc.getElementById('tall')
    const box = doc.getElementById('box')

    // 1. Root wheel notch at y=360: first slice commits and its scroll_to is answered by the kernel;
    // then a >500ms frame stall passes before the final glide rAF writes y=480 and deletes the glide.
    // A kernel packet echoing the answered intermediate scroll arrives BEFORE the next frame's async scroll event.
    paused = true
    tall.dispatchEvent(new view.WheelEvent('wheel', { deltaY: 120, deltaMode: 0, bubbles: true, cancelable: true, clientX: 200, clientY: 400 }))
    // Let the first slice's async scroll event fire and its scroll_to be sent + answered, while keeping Mirror2Wheel's rAF paused.
    await new Promise(resolve => setTimeout(resolve, 60))
    const intermediateY = view.scrollY
    const includedAtIntermediate = r.rootScrollIncluded
    // Stall >500ms so localScrollAt and scrollAnsweredAt both expire while the glide waits for its next frame.
    await new Promise(resolve => setTimeout(resolve, 560))
    // Final rAF runs now: completes 360 -> 480 and deletes the glide.
    runQueuedRafSync()
    const rightAfterFinalRaf = view.scrollY
    // Before the next frame's async scroll event can fire, the kernel delivers a packet echoing intermediateY.
    await r.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 2, base_sequence: 1, reset: false, css_width: 800, css_height: 800,
      device_scale_factor: 2, snapshot_complete: true, scroll: [0, intermediateY], focused: null,
      ops: [{ op: 'attr', id: 'n8', name: 'data-tick', value: '1' }], resources: [], tiles: [],
    }, includedAtIntermediate)
    const afterPacketBeforeScrollEvent = view.scrollY
    paused = false
    await new Promise(resolve => setTimeout(resolve, 150))
    const finalRootY = view.scrollY
    const rootScrollsSent = sent.filter(a => a.kind === 'scroll_to' && a.node_id === null).map(a => a.y)

    // 2. Same post-stall final-step race on a non-root overflow scroller (#box).
    paused = true
    box.dispatchEvent(new view.WheelEvent('wheel', { deltaY: 120, deltaMode: 0, bubbles: true, cancelable: true, clientX: 100, clientY: 100 }))
    await new Promise(resolve => setTimeout(resolve, 60))
    const boxIntermediate = box.scrollTop
    await new Promise(resolve => setTimeout(resolve, 560))
    runQueuedRafSync()
    const boxAfterFinalRaf = box.scrollTop
    await r.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 3, base_sequence: 2, reset: false, css_width: 800, css_height: 800,
      device_scale_factor: 2, snapshot_complete: true, scroll: [0, 480], focused: null,
      ops: [{ op: 'scroll', id: 'n6', scroll: [0, boxIntermediate] }], resources: [], tiles: [],
    }, r.rootScrollIncluded)
    const boxAfterPacket = box.scrollTop
    paused = false
    await new Promise(resolve => setTimeout(resolve, 150))
    const finalBoxY = box.scrollTop

    // 3. A second stall right after the final rAF (with scrollFrame still pacing) still protects the final
    // position from a late kernel packet until scroll_to(600) is flushed and answered.
    paused = true
    tall.dispatchEvent(new view.WheelEvent('wheel', { deltaY: 120, deltaMode: 0, bubbles: true, cancelable: true, clientX: 200, clientY: 400 }))
    await new Promise(resolve => setTimeout(resolve, 60))
    const step2Mid = view.scrollY
    const step2Included = r.rootScrollIncluded
    await new Promise(resolve => setTimeout(resolve, 560))
    runQueuedRafSync()
    const step2AfterFinalRaf = view.scrollY
    // Stall ANOTHER 560ms before unpausing rAF or receiving the async scroll event, then apply a packet echoing step2Mid.
    await new Promise(resolve => setTimeout(resolve, 560))
    await r.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 4, base_sequence: 3, reset: false, css_width: 800, css_height: 800,
      device_scale_factor: 2, snapshot_complete: true, scroll: [0, step2Mid], focused: null,
      ops: [{ op: 'attr', id: 'n8', name: 'data-tick', value: '2' }], resources: [], tiles: [],
    }, step2Included)
    const step2AfterLatePacket = view.scrollY
    paused = false
    const pendingLate = [...queued.values()]
    queued.clear()
    for (const fn of pendingLate) origRaf(fn)
    await new Promise(resolve => setTimeout(resolve, 150))
    const step2Final = view.scrollY

    r.close()
    return {
      intermediateY,
      rightAfterFinalRaf,
      afterPacketBeforeScrollEvent,
      finalRootY,
      rootScrollsSent,
      boxIntermediate,
      boxAfterFinalRaf,
      boxAfterPacket,
      finalBoxY,
      step2Mid,
      step2AfterFinalRaf,
      step2AfterLatePacket,
      step2Final,
    }
  })

  assert.ok(out.intermediateY > 360 && out.intermediateY < 480, `expected intermediateY in (360, 480), got ${out.intermediateY}`)
  assert.equal(out.rightAfterFinalRaf, 480, `final rAF should land at 480, got ${out.rightAfterFinalRaf}`)
  assert.equal(out.afterPacketBeforeScrollEvent, 480, `packet before async scroll event must not snap back from 480 to ${out.afterPacketBeforeScrollEvent}`)
  assert.equal(out.finalRootY, 480, `root scroll must remain at 480, got ${out.finalRootY}`)
  assert.equal(out.rootScrollsSent.at(-1), 480, `kernel must receive final scroll_to(480), got ${JSON.stringify(out.rootScrollsSent)}`)
  assert.ok(out.boxIntermediate > 0 && out.boxIntermediate < 120, `expected boxIntermediate in (0, 120), got ${out.boxIntermediate}`)
  assert.equal(out.boxAfterFinalRaf, 120, `box final rAF should land at 120, got ${out.boxAfterFinalRaf}`)
  assert.equal(out.boxAfterPacket, 120, `box packet before async scroll event must not snap back to ${out.boxAfterPacket}`)
  assert.equal(out.finalBoxY, 120, `box scroll must remain at 120, got ${out.finalBoxY}`)
  assert.ok(out.step2Mid > 480 && out.step2Mid < 600, `expected step2Mid in (480, 600), got ${out.step2Mid}`)
  assert.equal(out.step2AfterFinalRaf, 600, `step2 final rAF should land at 600, got ${out.step2AfterFinalRaf}`)
  assert.equal(out.step2AfterLatePacket, 600, `late packet after second 560ms stall must not snap back to ${out.step2AfterLatePacket}`)
  assert.equal(out.step2Final, 600, `step2 scroll must remain at 600, got ${out.step2Final}`)
})

// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: Mirror2RegionSlots.suspendForScroll walks composed Shadow DOM
// ancestors (assignedSlot -> parentElement -> ShadowRoot.host -> frameElement) so slotted
// opaque regions suspend cleanly when an enclosing Shadow DOM container scrolls.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-region-slots.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Slots', write: false,
})

test('MP-08/MP-10 Row 1449: suspendForScroll suspends slotted and nested-shadow regions inside Shadow DOM scrollers', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><iframe id="mirror" style="width:760px;height:560px;border:0"></iframe>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const mirror = document.getElementById('mirror')
    const doc = mirror.contentDocument
    doc.body.innerHTML = `
      <style>body{margin:0}.tile{display:block;width:120px;height:60px}</style>
      <div id="host1"><canvas id="cSlotted" class="tile" width="120" height="60"></canvas></div>
      <div id="host2"><div id="innerHost"></div></div>
      <div id="otherScroller" style="width:140px;height:80px;overflow:auto"><canvas id="cOther" class="tile" width="120" height="60"></canvas></div>
    `
    const sr1 = doc.getElementById('host1').attachShadow({ mode: 'open' })
    sr1.innerHTML = '<div id="scroller1" style="width:140px;height:80px;overflow:auto"><slot></slot></div>'
    const scroller1 = sr1.getElementById('scroller1')

    const sr2 = doc.getElementById('host2').attachShadow({ mode: 'open' })
    sr2.innerHTML = '<div id="scroller2" style="width:140px;height:80px;overflow:auto"><slot></slot></div>'
    const scroller2 = sr2.getElementById('scroller2')
    const innerSr = doc.getElementById('innerHost').attachShadow({ mode: 'open' })
    innerSr.innerHTML = '<canvas id="cNested" style="display:block;width:120px;height:60px" width="120" height="60"></canvas>'

    const nodes = new Map([
      ['n1', doc.getElementById('cSlotted')],
      ['n2', innerSr.getElementById('cNested')],
      ['n3', doc.getElementById('cOther')],
    ])
    const ids = new WeakMap([...nodes.entries()].map(([id, el]) => [el, id]))
    const records = new Map([...nodes.keys()].map(id => [id, { id, kind: 'tile', tag: 'canvas', size: [120, 60] }]))
    let published = []
    const slots = new Slots.Mirror2RegionSlots('sub1', {
      owner: document,
      record: id => records.get(id),
      node: id => nodes.get(id),
      id: el => ids.get(el),
      bind: () => () => {},
      scrollSyncPending: () => false,
    }, list => { published = list.map(s => s.region_id).sort() })

    for (const id of nodes.keys()) slots.add(id)
    slots.apply({ document_id: 'd1', sequence: 1, reset: true, device_scale_factor: 1, ops: [] })
    // Wait for IntersectionObserver to mark all three visible
    while (published.length < 3) await new Promise(requestAnimationFrame)
    const initial = [...published]

    // 1) Scrolling Shadow DOM #scroller1 must suspend slotted #cSlotted (n1), leaving n2 & n3 active
    slots.suspendForScroll(scroller1, 500)
    const afterScroller1 = [...published]

    // 2) Scrolling Shadow DOM #scroller2 must suspend nested-shadow slotted #cNested (n2), leaving n3 active
    slots.suspendForScroll(scroller2, 500)
    const afterScroller2 = [...published]

    // 3) Scrolling unrelated #otherScroller suspends only n3
    slots.suspendForScroll(doc.getElementById('otherScroller'), 500)
    const afterOther = [...published]

    slots.close()
    return { initial, afterScroller1, afterScroller2, afterOther }
  })

  assert.deepEqual(out.initial, ['n1', 'n2', 'n3'], 'all three regions must start visible')
  assert.deepEqual(out.afterScroller1, ['n2', 'n3'], 'scrolling Shadow DOM scroller1 must suspend slotted n1')
  assert.deepEqual(out.afterScroller2, ['n3'], 'scrolling Shadow DOM scroller2 must suspend nested-shadow slotted n2')
  assert.deepEqual(out.afterOther, [], 'scrolling otherScroller must suspend n3')
})

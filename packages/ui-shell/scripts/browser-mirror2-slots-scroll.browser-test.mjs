// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: verify Mirror2RegionSlots.suspendForScroll() suspends slotted regions
// inside a scrolling Shadow DOM container (crossing assignedSlot) while leaving
// regions outside that scroller active.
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

test('Row 1449: suspendForScroll suspends slotted regions inside a scrolling Shadow DOM container', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())

  const page = await browser.newPage({ viewport: { width: 640, height: 480 }, deviceScaleFactor: 2 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}</style><iframe id="f" style="width:600px;height:440px;border:0"></iframe>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const doc = document.querySelector('#f').contentDocument
    doc.open()
    doc.write('<!doctype html><style>*{margin:0}html,body{width:600px;height:440px}</style><body></body>')
    doc.close()

    const feed = doc.createElement('div')
    const sr = feed.attachShadow({ mode: 'open' })
    sr.innerHTML = '<div id="scroller" style="overflow-y:auto;width:240px;height:200px"><div style="height:600px"><slot></slot></div></div>'
    const slottedCanvas = doc.createElement('canvas')
    slottedCanvas.style.cssText = 'display:block;width:160px;height:90px'
    feed.appendChild(slottedCanvas)
    doc.body.appendChild(feed)

    const siblingCanvas = doc.createElement('canvas')
    siblingCanvas.style.cssText = 'display:block;width:160px;height:90px'
    doc.body.appendChild(siblingCanvas)

    const map = new Map([['n1', slottedCanvas], ['n2', siblingCanvas]])
    const rev = new Map([[slottedCanvas, 'n1'], [siblingCanvas, 'n2']])
    const rec = new Map([
      ['n1', { id: 'n1', kind: 'tile', tag: 'canvas', parent: 'n0', size: [160, 90] }],
      ['n2', { id: 'n2', kind: 'tile', tag: 'canvas', parent: 'n0', size: [160, 90] }],
    ])
    let latest = []
    const slots = new Slots.Mirror2RegionSlots('sub1', {
      owner: document,
      record: id => rec.get(id),
      node: id => map.get(id),
      id: node => rev.get(node),
      bind: () => () => {},
    }, list => { latest = list.map(s => s.region_id).sort() })

    slots.add('n1')
    slots.add('n2')
    slots.apply({ wire: 2, subscription_id: 'sub1', tab_id: 't', generation: 1, document_id: 'd1', device_scale_factor: 2, sequence: 1, reset: true, ops: [] })
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
    const before = [...latest]

    // Scrolling #scroller inside #shadow-root must suspend slotted n1 while keeping sibling n2 active.
    slots.suspendForScroll(sr.getElementById('scroller'), 500)
    const during = [...latest]
    slots.reset()
    return { before, during }
  })

  await page.close()
  assert.deepEqual(out, {
    before: ['n1', 'n2'],
    during: ['n2'],
  })
})

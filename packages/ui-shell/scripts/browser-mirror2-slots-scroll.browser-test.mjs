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

test('Row 3241 C2: suspendForScroll keeps <video> slots alive during document and scrolling-box scrolls while deferring compositedSize reads', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome',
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
    doc.write('<!doctype html><style>*{margin:0}html,body{width:600px;height:2000px}</style><body></body>')
    doc.close()

    const box = doc.createElement('div')
    box.style.cssText = 'overflow-y:auto;width:300px;height:200px'
    const inner = doc.createElement('div')
    inner.style.cssText = 'height:800px'
    const boxVideo = doc.createElement('video')
    boxVideo.style.cssText = 'display:block;width:240px;height:140px'
    const boxCanvas = doc.createElement('canvas')
    boxCanvas.style.cssText = 'display:block;width:120px;height:60px'
    inner.append(boxVideo, boxCanvas)
    box.append(inner)
    const docVideo = doc.createElement('video')
    docVideo.style.cssText = 'display:block;width:240px;height:140px'
    const compVideo = doc.createElement('video')
    compVideo.style.cssText = 'display:block;width:240px;height:140px;transform:scale(1.1)'
    doc.body.append(box, docVideo, compVideo)

    let boxVideoRectCalls = 0
    let docVideoRectCalls = 0
    const origBoxRect = boxVideo.getBoundingClientRect.bind(boxVideo)
    const origDocRect = docVideo.getBoundingClientRect.bind(docVideo)
    boxVideo.getBoundingClientRect = () => { boxVideoRectCalls++; return origBoxRect() }
    docVideo.getBoundingClientRect = () => { docVideoRectCalls++; return origDocRect() }

    const map = new Map([['vbox', boxVideo], ['cbox', boxCanvas], ['vdoc', docVideo], ['vcomp', compVideo]])
    const rev = new Map([[boxVideo, 'vbox'], [boxCanvas, 'cbox'], [docVideo, 'vdoc'], [compVideo, 'vcomp']])
    const rec = new Map([
      ['vbox', { id: 'vbox', kind: 'tile', tag: 'video', parent: 'n0', size: [240, 140] }],
      ['cbox', { id: 'cbox', kind: 'tile', tag: 'canvas', parent: 'n0', size: [120, 60] }],
      ['vdoc', { id: 'vdoc', kind: 'tile', tag: 'video', parent: 'n0', size: [240, 140] }],
      ['vcomp', { id: 'vcomp', kind: 'tile', tag: 'video', parent: 'n0', size: [240, 140] }],
    ])
    let latest = []
    let latestSlots = []
    let changedCalls = 0
    const slots = new Slots.Mirror2RegionSlots('sub1', {
      owner: document,
      record: id => rec.get(id),
      node: id => map.get(id),
      id: node => rev.get(node),
      bind: () => () => {},
    }, list => { changedCalls++; latestSlots = list; latest = list.map(s => s.region_id).sort() })

    slots.add('vbox')
    slots.add('cbox')
    slots.add('vdoc')
    slots.add('vcomp')
    const pkt = (sequence, reset, ops = []) => ({
      wire: 2, subscription_id: 'sub1', tab_id: 't', generation: 1, document_id: 'd1',
      device_scale_factor: 2, sequence, reset, ops,
    })
    slots.apply(pkt(1, true))
    for (let i = 0; i < 60 && latest.length < 4; i++) await new Promise(resolve => requestAnimationFrame(resolve))
    const before = [...latest]

    // 1) Scrolling the inner box must keep vbox & vdoc & vcomp alive while suspending cbox.
    boxVideoRectCalls = 0
    docVideoRectCalls = 0
    slots.suspendForScroll(box, 120)
    const duringBoxScroll = [...latest]
    for (let seq = 2; seq <= 5; seq++) {
      slots.apply(pkt(seq, false, [{ op: 'attr', id: 'other', name: 'style', value: `opacity:${seq}` }]))
    }
    const boxVideoRectCallsDuringScroll = boxVideoRectCalls

    // 2) Scrolling the root document must keep uncomposited videos alive while suspending composited vcomp.
    docVideoRectCalls = 0
    slots.suspendForScroll(doc, 80)
    const duringDocScroll = [...latest]
    docVideo.style.transform = 'scale(1.25)'
    slots.apply(pkt(6, false, [{ op: 'attr', id: 'vdoc', name: 'style', value: 'transform:scale(1.25)' }]))
    const docVideoRectCallsDuringScroll = docVideoRectCalls

    // 3) Once scroll settles, deferred compositedSize refresh runs and cbox + vcomp resume.
    await new Promise(resolve => setTimeout(resolve, 140))
    const afterSettle = [...latest]
    const vdocCompositedAfterSettle = latestSlots.find(s => s.region_id === 'vdoc')?.composited ?? null
    slots.reset()
    return {
      before,
      duringBoxScroll,
      duringDocScroll,
      boxVideoRectCallsDuringScroll,
      docVideoRectCallsDuringScroll,
      afterSettle,
      vdocCompositedAfterSettle,
    }
  })

  await page.close()
  assert.deepEqual(out.before, ['cbox', 'vbox', 'vcomp', 'vdoc'])
  assert.deepEqual(out.duringBoxScroll, ['vbox', 'vcomp', 'vdoc'], 'scrolling box must keep videos alive and only suspend canvas')
  assert.deepEqual(out.duringDocScroll, ['vbox', 'vdoc'], 'document scroll must keep uncomposited videos alive and suspend composited video')
  assert.equal(out.boxVideoRectCallsDuringScroll, 0, 'scrolling box must defer compositedSize reads for video')
  assert.equal(out.docVideoRectCallsDuringScroll, 0, 'document scroll must defer compositedSize reads for video')
  assert.deepEqual(out.afterSettle, ['cbox', 'vbox', 'vcomp', 'vdoc'], 'canvas and composited video must resume after scroll settles')
  assert.ok(out.vdocCompositedAfterSettle !== null, 'deferred transform on video must refresh after scroll settles')
})

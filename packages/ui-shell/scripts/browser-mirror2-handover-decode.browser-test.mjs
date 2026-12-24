// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: BrowserMirror2Renderer.readyForHandover() must await decode() on
// visible light-DOM, open Shadow DOM, and same-origin child-iframe <img> elements, must not block
// handover decoding off-screen or hidden <img> elements, and must skip full-DOM visibility scans
// when neither legacy font checks nor CSS placeholders are active (while still gating visible CSS placeholders).
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Mirror2', write: false,
})

function launchChrome() {
  return chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
}

async function openHarness(browser) {
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>html,body{margin:0;padding:0}#host{width:800px;height:600px;position:relative}#host iframe{width:800px;height:600px;border:0}</style><body><div id="host"></div></body>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  return page
}

test('Row 1449: readyForHandover decodes visible Shadow DOM and child-iframe images, skips off-screen/hidden image decodes, and skips idle full-DOM scans', async t => {
  const browser = await launchChrome()
  t.after(() => browser.close())
  const page = await openHarness(browser)

  const out = await page.evaluate(async () => {
    const pngBytes = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPj/HwADBwIAMCbHYQAAAABJRU5ErkJggg=='
    const raw = Uint8Array.from(atob(pngBytes), ch => ch.charCodeAt(0))
    const digest = [...new Uint8Array(await crypto.subtle.digest('SHA-256', raw))].map(b => b.toString(16).padStart(2, '0')).join('')
    const makeResource = key => ({ key, resource_id: digest, mime_type: 'image/png', data_base64: pngBytes })
    const host = document.getElementById('host')
    const renderer = new Mirror2.BrowserMirror2Renderer(host, async () => ({ accepted: true }))
    await renderer.ready()
    renderer.requireNativeFonts(true)

    await renderer.apply({
      wire: 2,
      subscription_id: 's1',
      tab_id: 't1',
      generation: 1,
      document_id: 'doc-1',
      css_width: 800,
      css_height: 600,
      device_scale_factor: 1,
      scroll: [0, 0],
      focused: null,
      selection: null,
      tiles: [],
      reset: true,
      snapshot_complete: true,
      root: 'n1',
      page_wheel: false,
      sequence: 1,
      base_sequence: null,
      resources: [
        makeResource('r1'),
        makeResource('r2'),
        makeResource('r3'),
        makeResource('r4'),
        makeResource('r5'),
        makeResource('r6'),
        makeResource('r7'),
      ],
      ops: [
        { op: 'fonts', id: 'n1', required: [] },
        { op: 'fonts', id: 'n10', required: [] },
        { op: 'fonts', id: 'n22', required: [] },
      ],
      nodes: [
        { id: 'n1', parent: null, kind: 'document' },
        { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
        { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
        { id: 'n4', parent: 'n2', kind: 'element', tag: 'body', attrs: { style: 'margin:0' } },
        // Visible light-DOM hero image
        { id: 'n5', parent: 'n4', kind: 'element', tag: 'img', attrs: { width: '80', height: '80' }, res: 'r1' },
        // Visible Shadow DOM host with visible <img>
        { id: 'n6', parent: 'n4', kind: 'element', tag: 'div', attrs: { style: 'width:100px;height:100px' } },
        { id: 'n7', parent: 'n6', kind: 'shadow' },
        { id: 'n8', parent: 'n7', kind: 'element', tag: 'img', attrs: { width: '80', height: '80' }, res: 'r5' },
        // Visible child iframe with visible <img>
        { id: 'n9', parent: 'n4', kind: 'frame', tag: 'iframe', attrs: { style: 'width:120px;height:120px;border:0' } },
        { id: 'n10', parent: 'n9', kind: 'document' },
        { id: 'n11', parent: 'n10', kind: 'element', tag: 'html' },
        { id: 'n12', parent: 'n11', kind: 'element', tag: 'body', attrs: { style: 'margin:0' } },
        { id: 'n13', parent: 'n12', kind: 'element', tag: 'img', attrs: { width: '80', height: '80' }, res: 'r6' },
        // Hidden display:none <img>
        { id: 'n14', parent: 'n4', kind: 'element', tag: 'img', attrs: { loading: 'lazy', width: '80', height: '80', style: 'display:none' }, res: 'r3' },
        // Closed <details> <img>
        { id: 'n15', parent: 'n4', kind: 'element', tag: 'details' },
        { id: 'n16', parent: 'n15', kind: 'element', tag: 'img', attrs: { loading: 'lazy', width: '80', height: '80' }, res: 'r4' },
        // Unrelated non-image div to detect unnecessary full-DOM scan
        { id: 'n17', parent: 'n4', kind: 'element', tag: 'div', attrs: { style: 'width:50px;height:20px' } },
        { id: 'n18', parent: 'n17', kind: 'text', text: 'visible' },
        // Tall spacer pushing off-screen <img> and off-screen child iframe far below fold
        { id: 'n19', parent: 'n4', kind: 'element', tag: 'div', attrs: { style: 'height:6000px' } },
        { id: 'n20', parent: 'n4', kind: 'element', tag: 'img', attrs: { loading: 'lazy', width: '80', height: '80' }, res: 'r2' },
        { id: 'n21', parent: 'n4', kind: 'frame', tag: 'iframe', attrs: { style: 'width:120px;height:120px;border:0' } },
        { id: 'n22', parent: 'n21', kind: 'document' },
        { id: 'n23', parent: 'n22', kind: 'element', tag: 'html' },
        { id: 'n24', parent: 'n23', kind: 'element', tag: 'body', attrs: { style: 'margin:0' } },
        { id: 'n25', parent: 'n24', kind: 'element', tag: 'img', attrs: { loading: 'lazy', width: '80', height: '80' }, res: 'r7' },
      ],
    })

    const heroImg = renderer.dom.get('n5')
    const simg = renderer.dom.get('n8')
    const fvisImg = renderer.dom.get('n13')
    const hiddenImg = renderer.dom.get('n14')
    const detailsImg = renderer.dom.get('n16')
    const probeDiv = renderer.dom.get('n17')
    const farImg = renderer.dom.get('n20')
    const foffImg = renderer.dom.get('n25')

    const calls = { hero: 0, shadow: 0, iframeVis: 0, hidden: 0, details: 0, far: 0, iframeOff: 0 }
    let shadowDecodeResolved = false, iframeDecodeResolved = false, probeDivRectCalls = 0

    const wrapSlow = (el, key, onDone) => {
      const orig = el.decode.bind(el)
      el.decode = () => {
        calls[key]++
        return new Promise(r => setTimeout(() => { onDone?.(); r(orig()) }, 40))
      }
    }
    const wrapNever = (el, key) => {
      el.decode = () => {
        calls[key]++
        return new Promise(() => {})
      }
    }

    wrapSlow(heroImg, 'hero')
    wrapSlow(simg, 'shadow', () => { shadowDecodeResolved = true })
    wrapSlow(fvisImg, 'iframeVis', () => { iframeDecodeResolved = true })
    wrapNever(hiddenImg, 'hidden')
    wrapNever(detailsImg, 'details')
    wrapNever(farImg, 'far')
    wrapNever(foffImg, 'iframeOff')

    const origProbeRect = probeDiv.getBoundingClientRect.bind(probeDiv)
    probeDiv.getBoundingClientRect = () => { probeDivRectCalls++; return origProbeRect() }

    const t0 = performance.now()
    const ready = await renderer.readyForHandover()
    const elapsedMs = +(performance.now() - t0).toFixed(1)

    renderer.close()
    return {
      ready,
      elapsedMs,
      calls,
      shadowDecodeResolved,
      iframeDecodeResolved,
      probeDivRectCalls,
    }
  })

  assert.equal(out.ready, true, `expected readyForHandover() to succeed without off-screen/hidden decode stall, got ${JSON.stringify(out)}`)
  assert.ok(out.elapsedMs < 1500, `expected readyForHandover() well under 3000ms timeout, got ${out.elapsedMs}ms (${JSON.stringify(out)})`)
  assert.equal(out.calls.hero, 1, `expected visible light-DOM <img> decode() awaited`)
  assert.equal(out.calls.shadow, 1, `expected visible Shadow DOM <img> decode() awaited, got ${JSON.stringify(out)}`)
  assert.equal(out.shadowDecodeResolved, true, `expected readyForHandover() to wait for Shadow DOM <img> decode()`)
  assert.equal(out.calls.iframeVis, 1, `expected visible child-iframe <img> decode() awaited, got ${JSON.stringify(out)}`)
  assert.equal(out.iframeDecodeResolved, true, `expected readyForHandover() to wait for child-iframe <img> decode()`)
  assert.equal(out.calls.hidden, 0, `expected display:none <img> decode() skipped, got ${out.calls.hidden}`)
  assert.equal(out.calls.details, 0, `expected closed <details> <img> decode() skipped, got ${out.calls.details}`)
  assert.equal(out.calls.far, 0, `expected off-screen <img> decode() skipped, got ${out.calls.far}`)
  assert.equal(out.calls.iframeOff, 0, `expected off-screen child-iframe <img> decode() skipped, got ${out.calls.iframeOff}`)
  assert.equal(out.probeDivRectCalls, 0, `expected idle full-DOM scan skipped when legacyChecks and placeholders are empty, got ${out.probeDivRectCalls}`)
})

test('Row 1449: readyForHandover still holds on visible CSS background-image placeholders and releases once bytes arrive', async t => {
  const browser = await launchChrome()
  t.after(() => browser.close())
  const page = await openHarness(browser)

  const out = await page.evaluate(async () => {
    const pngBytes = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPj/HwADBwIAMCbHYQAAAABJRU5ErkJggg=='
    const raw = Uint8Array.from(atob(pngBytes), ch => ch.charCodeAt(0))
    const digest = [...new Uint8Array(await crypto.subtle.digest('SHA-256', raw))].map(b => b.toString(16).padStart(2, '0')).join('')
    const host = document.getElementById('host')
    const renderer = new Mirror2.BrowserMirror2Renderer(host, async () => ({ accepted: true }))
    await renderer.ready()
    renderer.requireNativeFonts(true)

    await renderer.apply({
      wire: 2,
      subscription_id: 's1',
      tab_id: 't1',
      generation: 1,
      document_id: 'doc-css',
      css_width: 800,
      css_height: 600,
      device_scale_factor: 1,
      scroll: [0, 0],
      focused: null,
      selection: null,
      tiles: [],
      reset: true,
      snapshot_complete: true,
      root: 'n1',
      page_wheel: false,
      sequence: 1,
      base_sequence: null,
      resources: [],
      ops: [{ op: 'fonts', id: 'n1', required: [] }],
      nodes: [
        { id: 'n1', parent: null, kind: 'document' },
        { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
        { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
        { id: 'n4', parent: 'n2', kind: 'element', tag: 'body', attrs: { style: 'margin:0' } },
        { id: 'n5', parent: 'n4', kind: 'element', tag: 'div', attrs: { style: 'width:200px;height:120px;background-image:url("mr:r1")' } },
      ],
    })
    const whilePending = await renderer.readyForHandover()
    await renderer.apply({
      wire: 2,
      subscription_id: 's1',
      tab_id: 't1',
      generation: 1,
      document_id: 'doc-css',
      css_width: 800,
      css_height: 600,
      device_scale_factor: 1,
      scroll: [0, 0],
      focused: null,
      selection: null,
      tiles: [],
      reset: false,
      sequence: 2,
      base_sequence: 1,
      resources: [{ key: 'r1', resource_id: digest, mime_type: 'image/png', data_base64: pngBytes }],
      ops: [],
    })
    const afterArrived = await renderer.readyForHandover()
    renderer.close()
    return { whilePending, afterArrived }
  })

  assert.equal(out.whilePending, false, `expected visible pending CSS background-image placeholder to hold handover`)
  assert.equal(out.afterArrived, true, `expected handover to succeed once CSS background-image resource arrives`)
})

test('Row 1449: readyForHandover propagates clipped image rect across partially off-screen child iframe boundaries', async t => {
  const browser = await launchChrome()
  t.after(() => browser.close())
  const page = await openHarness(browser)

  const out = await page.evaluate(async () => {
    const pngBytes = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPj/HwADBwIAMCbHYQAAAABJRU5ErkJggg=='
    const raw = Uint8Array.from(atob(pngBytes), ch => ch.charCodeAt(0))
    const digest = [...new Uint8Array(await crypto.subtle.digest('SHA-256', raw))].map(b => b.toString(16).padStart(2, '0')).join('')
    const makeResource = key => ({ key, resource_id: digest, mime_type: 'image/png', data_base64: pngBytes })
    const host = document.getElementById('host')
    const renderer = new Mirror2.BrowserMirror2Renderer(host, async () => ({ accepted: true }))
    await renderer.ready()
    renderer.requireNativeFonts(true)

    // Partially off-screen child iframe: top=-500px, height=600px (with 10px border + 10px padding),
    // so the iframe intersects the main 800x600 viewport (bottom=140px), while its top child <img>
    // (child y=0..80 -> main y=-480..-400) is clipped above the main viewport and its lower child <img>
    // (child y=500..560 -> main y=20..80) is visible inside the main viewport.
    await renderer.apply({
      wire: 2,
      subscription_id: 's1',
      tab_id: 't1',
      generation: 1,
      document_id: 'doc-partial-frame',
      css_width: 800,
      css_height: 600,
      device_scale_factor: 1,
      scroll: [0, 0],
      focused: null,
      selection: null,
      tiles: [],
      reset: true,
      snapshot_complete: true,
      root: 'n1',
      page_wheel: false,
      sequence: 1,
      base_sequence: null,
      resources: [makeResource('r1'), makeResource('r2')],
      ops: [
        { op: 'fonts', id: 'n1', required: [] },
        { op: 'fonts', id: 'n6', required: [] },
      ],
      nodes: [
        { id: 'n1', parent: null, kind: 'document' },
        { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
        { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
        { id: 'n4', parent: 'n2', kind: 'element', tag: 'body', attrs: { style: 'margin:0;position:relative' } },
        { id: 'n5', parent: 'n4', kind: 'frame', tag: 'iframe', attrs: { style: 'position:absolute;left:0;top:-500px;width:240px;height:600px;border:10px solid transparent;padding:10px;display:block' } },
        { id: 'n6', parent: 'n5', kind: 'document' },
        { id: 'n7', parent: 'n6', kind: 'element', tag: 'html' },
        { id: 'n8', parent: 'n7', kind: 'element', tag: 'body', attrs: { style: 'margin:0' } },
        { id: 'n9', parent: 'n8', kind: 'element', tag: 'img', attrs: { loading: 'lazy', width: '80', height: '80', style: 'display:block' }, res: 'r1' },
        { id: 'n10', parent: 'n8', kind: 'element', tag: 'div', attrs: { style: 'height:420px' } },
        { id: 'n11', parent: 'n8', kind: 'element', tag: 'img', attrs: { width: '80', height: '60', style: 'display:block' }, res: 'r2' },
      ],
    })

    const clippedImg = renderer.dom.get('n9')
    const visibleImg = renderer.dom.get('n11')
    let clippedDecodeCalls = 0, visibleDecodeCalls = 0, visibleDecoded = false
    clippedImg.decode = () => { clippedDecodeCalls++; return new Promise(() => {}) }
    const origVisDecode = visibleImg.decode.bind(visibleImg)
    visibleImg.decode = () => {
      visibleDecodeCalls++
      return new Promise(r => setTimeout(() => { visibleDecoded = true; r(origVisDecode()) }, 40))
    }

    const t0 = performance.now()
    const ready = await renderer.readyForHandover()
    const elapsedMs = +(performance.now() - t0).toFixed(1)
    renderer.close()
    return { ready, elapsedMs, clippedDecodeCalls, visibleDecodeCalls, visibleDecoded }
  })

  assert.equal(out.ready, true, `expected readyForHandover() to skip clipped-away child-iframe <img>, got ${JSON.stringify(out)}`)
  assert.ok(out.elapsedMs < 1500, `expected no 3s decode timeout on clipped-away child-iframe <img>, got ${out.elapsedMs}ms`)
  assert.equal(out.clippedDecodeCalls, 0, `expected clipped-away child-iframe <img> decode() skipped, got ${out.clippedDecodeCalls}`)
  assert.equal(out.visibleDecodeCalls, 1, `expected visible child-iframe <img> decode() awaited, got ${out.visibleDecodeCalls}`)
  assert.equal(out.visibleDecoded, true, `expected visible child-iframe <img> decode() to finish before handover`)
})

test('Row 1449: the picture on screen waits for what the page shows, not for a file in slices nothing on screen uses, and never for long', async t => {
  const browser = await launchChrome()
  t.after(() => browser.close())
  const page = await openHarness(browser)

  const out = await page.evaluate(async () => {
    const pngBytes = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPj/HwADBwIAMCbHYQAAAABJRU5ErkJggg=='
    const raw = Uint8Array.from(atob(pngBytes), ch => ch.charCodeAt(0))
    const digest = [...new Uint8Array(await crypto.subtle.digest('SHA-256', raw))].map(b => b.toString(16).padStart(2, '0')).join('')
    const whole = key => ({ key, resource_id: digest, mime_type: 'image/png', data_base64: pngBytes })
    const head = { wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, css_width: 800, css_height: 600, device_scale_factor: 1, scroll: [0, 0], focused: null, selection: null, tiles: [] }
    const open = async (document_id, top, resources) => {
      const renderer = new Mirror2.BrowserMirror2Renderer(document.getElementById('host'), async () => ({ accepted: true }))
      await renderer.ready()
      renderer.requireNativeFonts(true)
      await renderer.apply({
        ...head, document_id, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false, sequence: 1, base_sequence: null, resources,
        ops: [{ op: 'fonts', id: 'n1', required: [] }],
        nodes: [
          { id: 'n1', parent: null, kind: 'document' },
          { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
          { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
          { id: 'n4', parent: 'n2', kind: 'element', tag: 'body', attrs: { style: 'margin:0' } },
          { id: 'n5', parent: 'n4', kind: 'element', tag: 'p' },
          { id: 'n6', parent: 'n5', kind: 'text', text: 'the page' },
          { id: 'n7', parent: 'n4', kind: 'element', tag: 'img', attrs: { style: `position:absolute;top:${top}px;width:100px;height:100px` }, res: 'r1' },
        ],
      })
      return renderer
    }
    const cut = 40
    const below = await open('doc-below', 9000, [{ ...whole('r1'), data_base64: pngBytes.slice(0, cut), offset: 0, total: pngBytes.length }])
    const offScreen = await below.readyForHandover()
    below.close()

    // The picture on screen never comes, while others keep coming.
    const missing = await open('doc-missing', 100, []), start = performance.now()
    let sequence = 1, waited = null
    const first = await missing.readyForHandover()
    while (performance.now() - start < 8000) {
      await new Promise(resolve => setTimeout(resolve, 250))
      sequence++
      await missing.apply({ ...head, document_id: 'doc-missing', reset: false, sequence, base_sequence: sequence - 1, resources: [whole(`r${sequence}0`)], ops: [] })
      if (await missing.readyForHandover()) { waited = performance.now() - start; break }
    }
    missing.close()
    return { offScreen, first, waited }
  })

  assert.equal(out.offScreen, true, 'a file that nothing on screen uses holds the page')
  assert.equal(out.first, false, 'a missing picture on screen holds the page at first')
  assert.ok(out.waited !== null && out.waited < 4000, `the page was held for ${out.waited} ms`)
})

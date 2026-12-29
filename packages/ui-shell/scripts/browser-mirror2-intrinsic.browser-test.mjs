// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-09/MP-10/MP-11. Verify viewer placeholder intrinsic sizing while decoded image bytes are in transit.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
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

const svgResource = (key, w, h, fill) => {
  const bytes = Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}"><rect width="${w}" height="${h}" fill="${fill}"/></svg>`)
  return {
    key,
    resource_id: createHash('sha256').update(bytes).digest('hex'),
    mime_type: 'image/svg+xml',
    data_base64: bytes.toString('base64'),
  }
}

test('MP-08/MP-10/MP-11: viewer reserves decoded intrinsic image geometry across sizing modes, updates, DPR2 and malformed attrs', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 900 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{width:800px;height:900px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const r1 = svgResource('r1', 240, 160, '#179378')
  const r2 = svgResource('r2', 300, 300, '#9d407e')
  const r3 = svgResource('r3', 400, 200, '#c86420')
  const r4 = svgResource('r4', 400, 240, '#aa2255')

  const result = await page.evaluate(async ({ r1, r2, r3, r4 }) => {
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async () => ({ accepted: true }))
    await r.ready()
    const base = {
      wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1',
      css_width: 800, css_height: 900, device_scale_factor: 1,
      scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
    }
    const read = () => {
      const d = r.frame.contentDocument
      const out = {}
      for (const el of d.querySelectorAll('img')) {
        const box = el.getBoundingClientRect()
        out[el.id] = { w: Number(box.width.toFixed(2)), h: Number(box.height.toFixed(2)), src: el.getAttribute('src'), srcset: el.getAttribute('srcset') }
      }
      return out
    }

    // Packet 1: snapshot with no resource bytes yet.
    await r.apply({
      ...base, base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false,
      nodes: [
        { id: 'n1', kind: 'document', parent: null },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'style', parent: 'n3', css: '*{margin:0;border:0}img{display:block}' },
        { id: 'n5', kind: 'element', tag: 'body', parent: 'n2' },
        { id: 'n6', kind: 'element', tag: 'img', parent: 'n5', res: 'r1', attrs: { id: 'auto', 'chariox-intrinsic': '240x160' } },
        { id: 'n7', kind: 'element', tag: 'img', parent: 'n5', res: 'r1', attrs: { id: 'w_auto', style: 'width:180px;height:auto', 'chariox-intrinsic': '240x160' } },
        { id: 'n8', kind: 'element', tag: 'img', parent: 'n5', res: 'r1', attrs: { id: 'h_auto', style: 'height:80px;width:auto', 'chariox-intrinsic': '240x160' } },
        { id: 'n9', kind: 'element', tag: 'div', parent: 'n5', attrs: { style: 'width:120px' } },
        { id: 'n10', kind: 'element', tag: 'img', parent: 'n9', res: 'r1', attrs: { id: 'clamped', style: 'max-width:100%;height:auto', 'chariox-intrinsic': '240x160' } },
        { id: 'n11', kind: 'element', tag: 'img', parent: 'n5', res: 'r2', attrs: { id: 'mismatch', width: '400', height: '100', style: 'width:160px;height:auto', 'chariox-intrinsic': '300x300' } },
        { id: 'n12', kind: 'element', tag: 'img', parent: 'n5', res: 'r1', attrs: { id: 'ar_fixed', style: 'aspect-ratio:16/9;width:160px;height:auto', 'chariox-intrinsic': '240x160' } },
        { id: 'n13', kind: 'element', tag: 'img', parent: 'n5', res: 'r1', attrs: { id: 'ar_auto', style: 'aspect-ratio:auto 16/9;width:160px;height:auto', 'chariox-intrinsic': '240x160' } },
        { id: 'n14', kind: 'element', tag: 'img', parent: 'n5', res: 'r4', attrs: { id: 'dpr2', 'chariox-density': '2', 'chariox-intrinsic': '200x120' } },
        { id: 'n15', kind: 'element', tag: 'img', parent: 'n5', res: 'r3', attrs: { id: 'pending', style: 'width:150px;height:auto' } },
        { id: 'n16', kind: 'element', tag: 'img', parent: 'n5', res: 'r3', attrs: { id: 'bad_zero', style: 'width:150px;height:auto', 'chariox-intrinsic': '0x100' } },
        { id: 'n17', kind: 'element', tag: 'img', parent: 'n5', res: 'r3', attrs: { id: 'bad_big', style: 'width:150px;height:auto', 'chariox-intrinsic': '999999x100' } },
        { id: 'n18', kind: 'element', tag: 'img', parent: 'n5', res: 'r3', attrs: { id: 'bad_inject', style: 'width:150px;height:auto', 'chariox-intrinsic': '100x100" onload="x' } },
      ],
    })
    const inflight = read()

    // Packet 2: source-pending image finishes decoding on source (intrinsic arrives before bytes).
    await r.apply({
      ...base, base_sequence: 1, sequence: 2, reset: false,
      ops: [{ op: 'attr', id: 'n15', name: 'chariox-intrinsic', value: '400x200' }],
    })
    const pendingDecoded = read()

    // Packet 3: resource bytes arrive -> zero layout shift.
    await r.apply({
      ...base, base_sequence: 2, sequence: 3, reset: false,
      resources: [r1, r2, r3, r4],
      ops: [],
    })
    const settled = read()

    // Packet 4: source replacement to an unseen resource key with new intrinsic size, then cleared (broken).
    await r.apply({
      ...base, base_sequence: 3, sequence: 4, reset: false,
      ops: [
        { op: 'res', id: 'n15', res: 'r99' },
        { op: 'attr', id: 'n15', name: 'chariox-intrinsic', value: '200x400' },
      ],
    })
    const replacedInflight = read()

    await r.apply({
      ...base, base_sequence: 4, sequence: 5, reset: false,
      ops: [{ op: 'attr', id: 'n15', name: 'chariox-intrinsic', value: null }],
    })
    const replacedBroken = read()

    r.close()
    return { inflight, pendingDecoded, settled, replacedInflight, replacedBroken }
  }, { r1, r2, r3, r4 })

  for (const [id, w, h] of [
    ['auto', 240, 160],
    ['w_auto', 180, 120],
    ['h_auto', 120, 80],
    ['clamped', 120, 80],
    ['mismatch', 160, 160],
    ['ar_fixed', 160, 90],
    ['ar_auto', 160, 106.66],
    ['dpr2', 200, 120],
  ]) {
    assert.deepEqual([result.inflight[id].w, result.inflight[id].h], [w, h], `${id} in-flight box`)
    assert.deepEqual([result.settled[id].w, result.settled[id].h], [w, h], `${id} settled box (zero shift)`)
  }
  assert.equal(result.inflight.pending.h, 0, 'source-pending image stays 0 height')
  assert.equal(result.inflight.bad_zero.h, 0, 'zero intrinsic falls back to 0x0')
  assert.equal(result.inflight.bad_big.h, 0, 'out-of-bounds intrinsic falls back to 0x0')
  assert.equal(result.inflight.bad_inject.h, 0, 'malformed intrinsic falls back to 0x0')
  assert.equal(result.pendingDecoded.pending.h, 75, 'pending image adopts intrinsic size once source decodes')
  assert.equal(result.settled.pending.h, 75, 'pending image keeps exact height when bytes arrive')
  assert.equal(result.replacedInflight.pending.h, 300, 'replaced image uses new intrinsic size while new bytes are in transit')
  assert.equal(result.replacedBroken.pending.h, 0, 'clearing intrinsic size on broken/pending replacement resets placeholder to 0x0')
})

test('Row 2546: ratio-only chariox-intrinsic ("W:H") keeps viewBox-only SVGs at container size with zero layout shift when bytes arrive', async t => {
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
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const viewBoxSvg = (key, vw, vh, fill) => {
    const bytes = Buffer.from(`<svg viewBox="0 0 ${vw} ${vh}" xmlns="http://www.w3.org/2000/svg"><rect width="${vw}" height="${vh}" fill="${fill}"/></svg>`)
    return { key, resource_id: createHash('sha256').update(bytes).digest('hex'), mime_type: 'image/svg+xml', data_base64: bytes.toString('base64') }
  }
  const r5 = viewBoxSvg('r5', 300, 300, '#224488')
  const r6 = viewBoxSvg('r6', 600, 300, '#884422')

  const result = await page.evaluate(async ({ r5, r6 }) => {
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async () => ({ accepted: true }))
    await r.ready()
    const base = {
      wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1',
      css_width: 768, css_height: 842, device_scale_factor: 1,
      scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
    }
    const raf = win => new Promise(resolve => win.requestAnimationFrame(() => win.requestAnimationFrame(resolve)))
    const boxOf = id => {
      const b = r.frame.contentDocument.getElementById(id).getBoundingClientRect()
      return [Number(b.width.toFixed(2)), Number(b.height.toFixed(2))]
    }

    await r.apply({
      ...base, base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false,
      nodes: [
        { id: 'n1', kind: 'document', parent: null },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'style', parent: 'n3', css: '*{margin:0;border:0}img{display:block}.icon{width:41px}#below{width:651px;height:80px}' },
        { id: 'n5', kind: 'element', tag: 'body', parent: 'n2' },
        { id: 'n6', kind: 'element', tag: 'div', parent: 'n5', attrs: { class: 'icon' } },
        { id: 'n7', kind: 'element', tag: 'img', parent: 'n6', res: 'r5', attrs: { id: 'sq', 'chariox-intrinsic': '150:150' } },
        { id: 'n8', kind: 'element', tag: 'div', parent: 'n5', attrs: { class: 'icon' } },
        { id: 'n9', kind: 'element', tag: 'img', parent: 'n8', res: 'r6', attrs: { id: 'wide', 'chariox-intrinsic': '300:150' } },
        { id: 'n10', kind: 'element', tag: 'img', parent: 'n5', res: 'r5', attrs: { id: 'bad_zero', 'chariox-intrinsic': '0:150' } },
        { id: 'n11', kind: 'element', tag: 'img', parent: 'n5', res: 'r5', attrs: { id: 'bad_inject', 'chariox-intrinsic': '150:150" onload="x' } },
        { id: 'n12', kind: 'element', tag: 'div', parent: 'n5', attrs: { id: 'below' } },
      ],
    })
    const win = r.frame.contentWindow
    let cls = 0
    const po = new win.PerformanceObserver(list => { for (const e of list.getEntries()) if (!e.hadRecentInput) cls += e.value })
    po.observe({ type: 'layout-shift', buffered: true })
    await raf(win)
    const inflight = { sq: boxOf('sq'), wide: boxOf('wide'), bad_zero: boxOf('bad_zero'), bad_inject: boxOf('bad_inject') }

    await r.apply({ ...base, base_sequence: 1, sequence: 2, reset: false, resources: [r5, r6], ops: [] })
    await raf(win)
    po.disconnect()
    const settled = { sq: boxOf('sq'), wide: boxOf('wide') }
    r.close()
    return { inflight, settled, cls }
  }, { r5, r6 })

  assert.deepEqual(result.inflight.sq, [41, 41], '1:1 ratio-only placeholder fills 41px container instead of inflating to 150x150')
  assert.deepEqual(result.settled.sq, [41, 41])
  assert.deepEqual(result.inflight.wide, [41, 20.5], '2:1 ratio-only placeholder preserves 2:1 ratio inside 41px container')
  assert.deepEqual(result.settled.wide, [41, 20.5])
  assert.equal(result.inflight.bad_zero[1], 0, 'zero ratio-only intrinsic falls back to 0x0')
  assert.equal(result.inflight.bad_inject[1], 0, 'malformed ratio-only intrinsic falls back to 0x0')
  assert.equal(result.cls, 0, `arriving viewBox-only SVGs must produce zero layout shift (got cls=${result.cls})`)
})

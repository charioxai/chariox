// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: upgrading an already-painted <img> (e.g. DPR 2 1x->2x candidate or LQIP->full-res)
// whose replacement resource bytes are still in flight must keep displaying the current image
// instead of replacing it with 0x0 PENDING_IMAGE (which collapses height and causes CLS + flash).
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

test('Row 1449: BrowserMirror2Renderer preserves painted <img> and SVG <image> during pending resource upgrade without CLS', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 2 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>html,body{margin:0}#host{width:800px;height:600px}#host iframe{width:800px;height:600px;border:0}</style><body><div id="host"></div></body>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const makePngResource = async (key, w, h, color) => {
      const c = document.createElement('canvas')
      c.width = w; c.height = h
      const ctx = c.getContext('2d')
      ctx.fillStyle = color
      ctx.fillRect(0, 0, w, h)
      const blob = await new Promise(resolve => c.toBlob(resolve, 'image/png'))
      const bytes = new Uint8Array(await blob.arrayBuffer())
      let bin = ''
      for (let i = 0; i < bytes.length; i += 32768) bin += String.fromCharCode(...bytes.subarray(i, i + 32768))
      const digest = [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))].map(b => b.toString(16).padStart(2, '0')).join('')
      return { key, resource_id: digest, mime_type: 'image/png', data_base64: btoa(bin) }
    }
    const raf2 = win => new Promise(r => win.requestAnimationFrame(() => win.requestAnimationFrame(r)))

    const r1 = await makePngResource('r1', 400, 200, '#2266dd')
    const r2 = await makePngResource('r2', 800, 400, '#22aa66')

    const host = document.getElementById('host')
    const renderer = new Mirror2.BrowserMirror2Renderer(host, async () => ({ accepted: true }))
    await renderer.ready()

    const basePacket = {
      wire: 2,
      subscription_id: 's1',
      tab_id: 't1',
      generation: 1,
      document_id: 'doc-img-upgrade',
      css_width: 800,
      css_height: 600,
      device_scale_factor: 2,
      scroll: [0, 0],
      focused: null,
      selection: null,
      tiles: [],
      page_wheel: false,
    }

    // Initial snapshot with r1 (1x) already delivered, plus a fresh unhydrated img (rPending) and an SVG <image> (r1).
    await renderer.apply({
      ...basePacket,
      reset: true,
      snapshot_complete: true,
      root: 'n1',
      sequence: 1,
      base_sequence: null,
      resources: [r1],
      nodes: [
        { id: 'n1', parent: null, kind: 'document' },
        { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
        { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
        { id: 'n4', parent: 'n2', kind: 'element', tag: 'body', attrs: { style: 'margin:0' } },
        { id: 'n5', parent: 'n4', kind: 'element', tag: 'img', attrs: { id: 'hero', style: 'display:block;width:400px;height:auto' }, res: 'r1' },
        { id: 'n6', parent: 'n4', kind: 'element', tag: 'p', attrs: { id: 'below', style: 'margin:0;height:80px' } },
        { id: 'n7', parent: 'n6', kind: 'text', text: 'Article content below hero image' },
        { id: 'n8', parent: 'n4', kind: 'element', tag: 'img', attrs: { id: 'fresh', alt: 'fallback' }, res: 'r99' },
        { id: 'n9', parent: 'n4', kind: 'element', tag: 'svg', ns: 'svg', attrs: { width: '100', height: '50' } },
        { id: 'n10', parent: 'n9', kind: 'element', tag: 'image', ns: 'svg', attrs: { id: 'svgimg', width: '100', height: '50' }, res: 'r1' },
      ],
    })

    const doc = renderer.frame.contentDocument
    const win = renderer.frame.contentWindow
    const hero = doc.getElementById('hero')
    const below = doc.getElementById('below')
    const fresh = doc.getElementById('fresh')
    const svgimg = doc.getElementById('svgimg')

    await hero.decode()
    await raf2(win)

    const initialHeight = Math.round(hero.getBoundingClientRect().height)
    const initialBelowTop = Math.round(below.getBoundingClientRect().top)
    const initialFreshIsPending = (fresh.getAttribute('src') || '').startsWith('data:image/svg+xml,')
    const initialSvgHref = svgimg.getAttribute('href') || ''

    // Measure CLS across the DPR 2 upgrade (packet 2 sends op:res + chariox-density BEFORE r2 bytes arrive in packet 3)
    let cls = 0
    const po = new win.PerformanceObserver(list => {
      for (const e of list.getEntries()) if (!e.hadRecentInput) cls += e.value
    })
    po.observe({ type: 'layout-shift', buffered: false })

    // Packet 2: res -> r2 and chariox-density -> 2, while r2 bytes are still in flight (not in packet.resources yet)
    await renderer.apply({
      ...basePacket,
      reset: false,
      sequence: 2,
      base_sequence: 1,
      resources: [],
      ops: [
        { op: 'res', id: 'n5', res: 'r2' },
        { op: 'attr', id: 'n5', name: 'chariox-density', value: '2' },
        { op: 'res', id: 'n10', res: 'r2' },
      ],
    })
    await raf2(win)

    const midFlightHeight = Math.round(hero.getBoundingClientRect().height)
    const midFlightBelowTop = Math.round(below.getBoundingClientRect().top)
    const midFlightSrc = hero.getAttribute('src') || ''
    const midFlightSvgHref = svgimg.getAttribute('href') || ''

    // Packet 3: r2 bytes arrive
    await renderer.apply({
      ...basePacket,
      reset: false,
      sequence: 3,
      base_sequence: 2,
      resources: [r2],
      ops: [],
    })
    await hero.decode()
    await raf2(win)

    const finalHeight = Math.round(hero.getBoundingClientRect().height)
    const finalBelowTop = Math.round(below.getBoundingClientRect().top)
    const finalSrcset = hero.getAttribute('srcset') || ''
    const finalNaturalWidth = hero.naturalWidth
    const finalSvgHref = svgimg.getAttribute('href') || ''

    // Packet 4: explicit removal (res: null) still clears both <img> and SVG <image>
    await renderer.apply({
      ...basePacket,
      reset: false,
      sequence: 4,
      base_sequence: 3,
      resources: [],
      ops: [
        { op: 'res', id: 'n5', res: null },
        { op: 'res', id: 'n10', res: null },
      ],
    })
    const clearedSrc = hero.getAttribute('src')
    const clearedSrcset = hero.getAttribute('srcset')
    const clearedSvgHref = svgimg.getAttribute('href')

    po.disconnect()
    renderer.close()
    return {
      initialHeight,
      initialBelowTop,
      initialFreshIsPending,
      initialSvgHrefStartsBlob: initialSvgHref.startsWith('blob:'),
      midFlightHeight,
      midFlightBelowTop,
      midFlightKeptBlob: midFlightSrc.startsWith('blob:'),
      midFlightSvgKept: midFlightSvgHref === initialSvgHref && midFlightSvgHref.startsWith('blob:'),
      finalHeight,
      finalBelowTop,
      finalSrcsetHas2x: finalSrcset.endsWith(' 20000w') && finalSrcset.startsWith('blob:'),
      finalNaturalWidth,
      finalSvgUpdated: finalSvgHref.startsWith('blob:') && finalSvgHref !== initialSvgHref,
      cls,
      clearedSrc,
      clearedSrcset,
      clearedSvgHref,
    }
  })

  assert.equal(out.initialHeight, 200)
  assert.equal(out.initialFreshIsPending, true, `fresh unhydrated img should still use PENDING_IMAGE: ${JSON.stringify(out)}`)
  assert.equal(out.midFlightHeight, 200, `img collapsed during pending upgrade: ${JSON.stringify(out)}`)
  assert.equal(out.midFlightBelowTop, out.initialBelowTop, `content below img shifted during pending upgrade: ${JSON.stringify(out)}`)
  assert.equal(out.midFlightKeptBlob, true, `expected previous painted blob src to stay while r2 is in flight: ${JSON.stringify(out)}`)
  assert.equal(out.midFlightSvgKept, true, `expected previous SVG <image> href to stay while r2 is in flight: ${JSON.stringify(out)}`)
  assert.equal(out.finalHeight, 200, `final img height changed after 2x swap: ${JSON.stringify(out)}`)
  assert.equal(out.finalBelowTop, out.initialBelowTop, `content below img shifted after 2x swap: ${JSON.stringify(out)}`)
  assert.equal(out.finalSrcsetHas2x, true, `expected 2x srcset after r2 arrival: ${JSON.stringify(out)}`)
  assert.equal(out.finalNaturalWidth, 400, `expected 400px CSS naturalWidth for 800px 2x image: ${JSON.stringify(out)}`)
  assert.equal(out.finalSvgUpdated, true, `expected SVG <image> href to update on r2 arrival: ${JSON.stringify(out)}`)
  assert.equal(out.cls, 0, `expected 0 CLS across 1x->2x upgrade, got ${out.cls}`)
  assert.equal(out.clearedSrc, null)
  assert.equal(out.clearedSrcset, null)
  assert.equal(out.clearedSvgHref, null)
})

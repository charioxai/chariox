// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: BrowserMirror2Renderer.apply() must attach fonts and release kept deferred box heights
// before applying scroll positions (so scrolled snapshot_complete packets clamp against real layout
// height and avoid double layouts), and must skip forced scrollTo(0, 0) / scrollX / scrollY layout
// reads on a fresh document reset already at origin [0, 0].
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

test('Row 1449: fresh document reset at [0, 0] skips forced scrollTo/scrollY layout read while non-zero and same-document resets still scroll', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>html,body{margin:0;padding:0}#host{width:800px;height:600px}#host iframe{width:800px;height:600px;border:0}</style><body><div id="host"></div></body>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const host = document.getElementById('host')
    const renderer = new Mirror2.BrowserMirror2Renderer(host, async () => ({ accepted: true }))
    await renderer.ready()

    const win = renderer.frame.contentWindow
    let scrollToCalls = 0
    const origScrollTo = win.scrollTo.bind(win)
    win.scrollTo = (...args) => { scrollToCalls++; return origScrollTo(...args) }

    const basePacket = {
      wire: 2,
      subscription_id: 's1',
      tab_id: 't1',
      generation: 1,
      css_width: 800,
      css_height: 600,
      device_scale_factor: 1,
      focused: null,
      selection: null,
      tiles: [],
      page_wheel: false,
      resources: [],
    }

    const tallNodes = [
      { id: 'n1', parent: null, kind: 'document' },
      { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
      { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
      { id: 'n4', parent: 'n3', kind: 'element', tag: 'style', css: 'body{margin:0}.spacer{height:2400px}' },
      { id: 'n5', parent: 'n2', kind: 'element', tag: 'body' },
      { id: 'n6', parent: 'n5', kind: 'element', tag: 'div', attrs: { class: 'spacer' } },
    ]

    // 1) Fresh document reset at [0, 0] must not invoke scrollTo (avoids forced sync layout during apply).
    await renderer.apply({
      ...basePacket,
      document_id: 'doc-origin',
      reset: true,
      snapshot_complete: true,
      root: 'n1',
      sequence: 1,
      base_sequence: null,
      scroll: [0, 0],
      nodes: tallNodes,
    })
    const callsAfterFreshOrigin = scrollToCalls

    // 2) Same-document reset with non-zero scroll MUST scroll to 600.
    await renderer.apply({
      ...basePacket,
      document_id: 'doc-origin',
      reset: true,
      snapshot_complete: true,
      root: 'n1',
      sequence: 2,
      base_sequence: null,
      scroll: [0, 600],
      nodes: tallNodes,
    })
    const yAfterNonZero = win.scrollY

    // 3) Same-document reset back to [0, 0] MUST scroll back to 0.
    await renderer.apply({
      ...basePacket,
      document_id: 'doc-origin',
      reset: true,
      snapshot_complete: true,
      root: 'n1',
      sequence: 3,
      base_sequence: null,
      scroll: [0, 0],
      nodes: tallNodes,
    })
    const yAfterSameDocOrigin = win.scrollY

    // 4) New document reset with non-zero scroll [0, 450] MUST scroll to 450.
    await renderer.apply({
      ...basePacket,
      document_id: 'doc-scrolled',
      reset: true,
      snapshot_complete: true,
      root: 'n1',
      sequence: 4,
      base_sequence: null,
      scroll: [0, 450],
      nodes: tallNodes,
    })
    const yAfterNewDocScrolled = renderer.frame.contentWindow.scrollY

    renderer.close()
    return { callsAfterFreshOrigin, yAfterNonZero, yAfterSameDocOrigin, yAfterNewDocScrolled }
  })

  assert.equal(out.callsAfterFreshOrigin, 0, `expected 0 scrollTo calls on fresh document reset at [0, 0], got ${JSON.stringify(out)}`)
  assert.equal(out.yAfterNonZero, 600)
  assert.equal(out.yAfterSameDocOrigin, 0)
  assert.equal(out.yAfterNewDocScrolled, 450)
})

test('Row 1449: snapshot_complete releases kept deferred box heights before applying root scroll so scroll is not clamped prematurely', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>html,body{margin:0;padding:0}#host{width:800px;height:600px}#host iframe{width:800px;height:600px;border:0}</style><body><div id="host"></div></body>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const host = document.getElementById('host')
    const renderer = new Mirror2.BrowserMirror2Renderer(host, async () => ({ accepted: true }))
    await renderer.ready()

    const basePacket = {
      wire: 2,
      subscription_id: 's1',
      tab_id: 't1',
      generation: 1,
      document_id: 'doc-kept-scroll',
      css_width: 800,
      css_height: 600,
      device_scale_factor: 1,
      focused: null,
      selection: null,
      tiles: [],
      page_wheel: false,
      resources: [],
    }

    // 1) Viewport-first reset with a deferred box temporarily kept at height 100px.
    await renderer.apply({
      ...basePacket,
      reset: true,
      snapshot_viewport_complete: true,
      snapshot_complete: false,
      root: 'n1',
      sequence: 1,
      base_sequence: null,
      scroll: [0, 0],
      nodes: [
        { id: 'n1', parent: null, kind: 'document' },
        { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
        { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
        { id: 'n4', parent: 'n3', kind: 'element', tag: 'style', css: 'body{margin:0}#kept{overflow:hidden}.inner{height:3000px}' },
        { id: 'n5', parent: 'n2', kind: 'element', tag: 'body' },
        { id: 'n6', parent: 'n5', kind: 'element', tag: 'div', attrs: { id: 'kept' }, deferred: [0, 0, 800, 100, 100, 0, 0] },
      ],
    })

    // 2) Completion packet fills the deferred box with a 3000px child and requests scroll [0, 1500].
    // If releaseKept() runs after scrollTo, the pinned 100px height clamps scrollY to 0.
    await renderer.apply({
      ...basePacket,
      reset: false,
      snapshot_complete: true,
      sequence: 2,
      base_sequence: 1,
      scroll: [0, 1500],
      ops: [{
        op: 'children',
        id: 'n6',
        children: ['n7'],
        nodes: [{ id: 'n7', parent: 'n6', kind: 'element', tag: 'div', attrs: { class: 'inner' } }],
      }],
    })

    const win = renderer.frame.contentWindow
    const keptEl = renderer.frame.contentDocument.getElementById('kept')
    const scrollY = win.scrollY
    const keptHeight = keptEl.getBoundingClientRect().height
    renderer.close()
    return { scrollY, keptHeight }
  })

  assert.equal(out.keptHeight, 3000, `expected kept box to release to 3000px, got ${JSON.stringify(out)}`)
  assert.equal(out.scrollY, 1500, `expected scrollY to reach 1500 after releaseKept, got ${JSON.stringify(out)}`)
})

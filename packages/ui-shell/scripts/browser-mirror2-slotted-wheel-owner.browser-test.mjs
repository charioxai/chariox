// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: wheel scroll ownership and child-frame chaining walk assignedSlot
// so Shadow DOM scroll containers wrapping slotted content or slotted iframes never snap back.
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

test('MP-08/MP-10 Row 1449: slotted Shadow DOM scroller retains wheel ownership and receives chained child-iframe wheel', async t => {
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
      { id: 'n4', kind: 'element', tag: 'style', parent: 'n3', css: '*{margin:0;box-sizing:border-box}#slotted{height:1200px}#child{width:300px;height:120px;border:0;display:block}' },
      { id: 'n5', kind: 'element', tag: 'body', parent: 'n2' },
      // 1) Host with Shadow DOM scroll-snap container wrapping <slot> (native wheel handoff relies on wheelOwner())
      { id: 'n6', kind: 'element', tag: 'div', parent: 'n5', attrs: { id: 'host' } },
      { id: 'n7', kind: 'shadow', parent: 'n6' },
      { id: 'n8', kind: 'element', tag: 'style', parent: 'n7', css: '#scroller{height:160px;overflow-y:auto;scroll-snap-type:y mandatory}' },
      { id: 'n9', kind: 'element', tag: 'div', parent: 'n7', attrs: { id: 'scroller' }, scroll: [0, 100] },
      { id: 'n10', kind: 'element', tag: 'slot', parent: 'n9' },
      { id: 'n11', kind: 'element', tag: 'div', parent: 'n6', attrs: { id: 'slotted' } },
      // 2) Host with Shadow DOM scroll container wrapping a slotted same-origin iframe
      { id: 'n12', kind: 'element', tag: 'div', parent: 'n5', attrs: { id: 'frameHost' } },
      { id: 'n13', kind: 'shadow', parent: 'n12' },
      { id: 'n14', kind: 'element', tag: 'style', parent: 'n13', css: '#outer{height:160px;overflow-y:auto}#tail{height:1200px}' },
      { id: 'n15', kind: 'element', tag: 'div', parent: 'n13', attrs: { id: 'outer' } },
      { id: 'n16', kind: 'element', tag: 'slot', parent: 'n15' },
      { id: 'n17', kind: 'element', tag: 'div', parent: 'n15', attrs: { id: 'tail' } },
      { id: 'n18', kind: 'frame', tag: 'iframe', parent: 'n12', attrs: { id: 'child' } },
      { id: 'n19', kind: 'document', parent: 'n18' },
      { id: 'n20', kind: 'element', tag: 'html', parent: 'n19' },
      { id: 'n21', kind: 'element', tag: 'head', parent: 'n20' },
      { id: 'n22', kind: 'element', tag: 'body', parent: 'n20' },
      { id: 'n23', kind: 'element', tag: 'div', parent: 'n22', attrs: { id: 'leaf' } },
    ]
    await r.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 1, base_sequence: null, reset: true, css_width: 800, css_height: 800,
      device_scale_factor: 1, snapshot_complete: true, scroll: [0, 0], focused: null,
      root: 'n1', nodes, ops: [], resources: [], tiles: [],
    })
    const doc = r.frame.contentDocument
    const view = r.frame.contentWindow
    const host = doc.getElementById('host')
    const scroller = host.shadowRoot.getElementById('scroller')
    const slotted = doc.getElementById('slotted')
    const frameHost = doc.getElementById('frameHost')
    const outer = frameHost.shadowRoot.getElementById('outer')
    const child = doc.getElementById('child')
    const leaf = child.contentDocument.getElementById('leaf')

    // 1) Wheel over slotted light-DOM element inside Shadow DOM scroll-snap #scroller; wheelOwner() must claim #scroller so stale kernel scroll op does NOT snap back.
    slotted.dispatchEvent(new view.WheelEvent('wheel', { deltaY: 120, deltaMode: 0, bubbles: true, composed: true, cancelable: true, clientX: 100, clientY: 50 }))
    const scrollerBeforeStale = scroller.scrollTop
    await r.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 2, base_sequence: 1, reset: false, css_width: 800, css_height: 800,
      device_scale_factor: 1, snapshot_complete: true, scroll: [0, 0], focused: null,
      ops: [{ op: 'scroll', id: 'n9', scroll: [0, 0] }], resources: [], tiles: [],
    })
    const scrollerAfterStale = scroller.scrollTop

    // 2) Wheel inside non-scrollable iframe slotted into Shadow DOM #outer must chain to #outer and resist stale snap-back.
    leaf.dispatchEvent(new child.contentWindow.WheelEvent('wheel', { deltaY: 120, deltaMode: 0, bubbles: true, composed: true, cancelable: true, clientX: 50, clientY: 50 }))
    await new Promise(resolve => setTimeout(resolve, 60))
    const outerBeforeStale = outer.scrollTop
    await r.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 3, base_sequence: 2, reset: false, css_width: 800, css_height: 800,
      device_scale_factor: 1, snapshot_complete: true, scroll: [0, 0], focused: null,
      ops: [{ op: 'scroll', id: 'n15', scroll: [0, 0] }], resources: [], tiles: [],
    })
    const outerAfterStale = outer.scrollTop
    await new Promise(resolve => setTimeout(resolve, 250))
    const outerFinal = outer.scrollTop

    r.close()
    return { scrollerBeforeStale, scrollerAfterStale, outerBeforeStale, outerAfterStale, outerFinal }
  })

  assert.equal(out.scrollerBeforeStale, 100, `expected initial slotted shadow scroller at 100, got ${out.scrollerBeforeStale}`)
  assert.equal(out.scrollerAfterStale, 100, `stale kernel scroll snapped slotted shadow scroll-snap container back: ${out.scrollerBeforeStale} -> ${out.scrollerAfterStale}`)

  assert.ok(out.outerBeforeStale > 0, `expected wheel inside slotted iframe to chain to shadow #outer, got ${out.outerBeforeStale}`)
  assert.ok(out.outerAfterStale >= out.outerBeforeStale, `stale kernel scroll snapped shadow #outer back: ${out.outerBeforeStale} -> ${out.outerAfterStale}`)
  assert.equal(out.outerFinal, 120, `expected shadow #outer final scrollTop 120, got ${out.outerFinal}`)
})

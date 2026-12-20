// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-09/MP-10/MP-11. Verify viewer scroll anchoring during active scroll and post-scroll cooldown.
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

test('MP-08/MP-10/MP-11: viewer anchors above-the-fold ad expand/collapse while scrolling and respects overflow-anchor: none', async t => {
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
    const mkNodes = (extraCss = '') => [
      { id: 'n1', kind: 'document', parent: null },
      { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
      { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
      { id: 'n4', kind: 'element', tag: 'style', parent: 'n3', css: `*{margin:0;box-sizing:border-box}${extraCss}header{position:fixed;top:0;left:0;right:0;height:60px;background:#111}main{padding-top:60px}#ad{height:0;overflow:hidden}.p{height:100px;width:1400px}` },
      { id: 'n5', kind: 'element', tag: 'body', parent: 'n2' },
      { id: 'n6', kind: 'element', tag: 'header', parent: 'n5' },
      { id: 'n7', kind: 'element', tag: 'main', parent: 'n5' },
      { id: 'n8', kind: 'element', tag: 'div', parent: 'n7', attrs: { id: 'ad' } },
      ...Array.from({ length: 35 }, (_, i) => ({ id: `n${10 + i}`, kind: 'element', tag: 'div', parent: 'n7', attrs: { id: `p${i}`, class: 'p' } })),
    ]
    const base = (docId, scroll = [0, 1200]) => ({
      wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: docId,
      css_width: 800, css_height: 800, device_scale_factor: 1,
      scroll, focused: null, selection: null, resources: [], tiles: [],
    })
    const wait = ms => new Promise(resolve => setTimeout(resolve, ms))

    const waitPainted = async () => {
      for (let i = 0; i < 40 && !r.painted; i++) await wait(10)
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
    }

    const scrollAndWait = async (docEl, winEl, x, y) => {
      const fired = new Promise(resolve => winEl.addEventListener('scroll', resolve, { once: true }))
      winEl.scrollTo({ left: x, top: y, behavior: 'instant' })
      await fired
      await wait(10)
    }

    // 1. Default page: during active post-scroll cooldown, ad expands +250px and collapses -250px with zero visible jump.
    await r.apply({ ...base('d1', [0, 1200]), base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false, nodes: mkNodes() })
    await waitPainted()
    const win = r.frame.contentWindow, doc = r.frame.contentDocument
    await scrollAndWait(doc, win, 0, 1320)
    const beforeTop = Math.round(doc.getElementById('p14').getBoundingClientRect().top)
    const sentBeforeAlreadyAnchored = sent.length
    // Kernel already anchored 1320 -> 1570; viewer must anchor immediately in apply() and send no extra scroll_to.
    await r.apply({ ...base('d1', [0, 1570]), base_sequence: 1, sequence: 2, reset: false, ops: [{ op: 'attr', id: 'n8', name: 'style', value: 'height:250px' }] })
    await wait(10)
    const afterExpand = { y: Math.round(win.scrollY), top: Math.round(doc.getElementById('p14').getBoundingClientRect().top), extraInputs: sent.length - sentBeforeAlreadyAnchored }

    // Ad collapses back to 0px while kernel was still behind (stale scroll [0, 1570]): viewer anchors and syncs scroll_to.
    const sentBeforeCollapse = sent.length
    await r.apply({ ...base('d1', [0, 1570]), base_sequence: 2, sequence: 3, reset: false, ops: [{ op: 'attr', id: 'n8', name: 'style', value: 'height:0px' }] })
    await wait(10)
    const afterCollapse = { y: Math.round(win.scrollY), top: Math.round(doc.getElementById('p14').getBoundingClientRect().top), syncSent: sent.length - sentBeforeCollapse }

    // In-viewport expansion below topmost visible paragraph must NOT falsely anchor.
    const beforeAccTop = Math.round(doc.getElementById('p14').getBoundingClientRect().top)
    await r.apply({ ...base('d1', [0, 1320]), base_sequence: 3, sequence: 4, reset: false, ops: [{ op: 'attr', id: 'n28', name: 'style', value: 'height:300px' }] })
    const afterAcc = { y: Math.round(win.scrollY), top: Math.round(doc.getElementById('p14').getBoundingClientRect().top), beforeAccTop }

    // 2. Author opt-out (html { overflow-anchor: none }): must NOT falsely anchor.
    await r.apply({ ...base('d2', [0, 1200]), base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false, nodes: mkNodes('html{overflow-anchor:none}') })
    await waitPainted()
    const win2 = r.frame.contentWindow, doc2 = r.frame.contentDocument
    await scrollAndWait(doc2, win2, 0, 1320)
    const optBeforeTop = Math.round(doc2.getElementById('p14').getBoundingClientRect().top)
    await r.apply({ ...base('d2', [0, 1320]), base_sequence: 1, sequence: 2, reset: false, ops: [{ op: 'attr', id: 'n8', name: 'style', value: 'height:250px' }] })
    const optAfter = { y: Math.round(win2.scrollY), top: Math.round(doc2.getElementById('p14').getBoundingClientRect().top), beforeTop: optBeforeTop }

    // 3. scrollY === 0 with scrollX > 0: must NOT vertically anchor at top of document.
    await r.apply({ ...base('d3', [100, 0]), base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false, nodes: mkNodes() })
    await waitPainted()
    const win3 = r.frame.contentWindow, doc3 = r.frame.contentDocument
    await scrollAndWait(doc3, win3, 150, 0)
    await r.apply({ ...base('d3', [150, 0]), base_sequence: 1, sequence: 2, reset: false, ops: [{ op: 'attr', id: 'n8', name: 'style', value: 'height:250px' }] })
    const atTopAfter = { x: Math.round(win3.scrollX), y: Math.round(win3.scrollY) }

    // 4. At-rest (not actively scrolling): above-the-fold expansion with unchanged kernel scroll anchors in the same frame without echoing scroll_to.
    await r.apply({ ...base('d4', [0, 1200]), base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false, nodes: mkNodes() })
    await waitPainted()
    const win4 = r.frame.contentWindow, doc4 = r.frame.contentDocument
    const restBeforeTop = Math.round(doc4.getElementById('p14').getBoundingClientRect().top)
    const sentBeforeRest = sent.length
    await r.apply({ ...base('d4', [0, 1200]), base_sequence: 1, sequence: 2, reset: false, ops: [{ op: 'attr', id: 'n8', name: 'style', value: 'height:250px' }] })
    await wait(10)
    const restAfter = { y: Math.round(win4.scrollY), top: Math.round(doc4.getElementById('p14').getBoundingClientRect().top), beforeTop: restBeforeTop, extraInputs: sent.length - sentBeforeRest }

    r.close()
    return { beforeTop, afterExpand, afterCollapse, afterAcc, optAfter, atTopAfter, restAfter }
  })

  assert.equal(out.afterExpand.y, 1570, 'viewer anchors scrollY by +250px during cooldown')
  assert.equal(out.afterExpand.top, out.beforeTop, 'visible paragraph stays stationary on ad expand')
  assert.equal(out.afterExpand.extraInputs, 0, 'no extra scroll_to when kernel packet already matches anchored scrollY')
  assert.equal(out.afterCollapse.y, 1320, 'viewer anchors scrollY by -250px on ad collapse')
  assert.equal(out.afterCollapse.top, out.beforeTop, 'visible paragraph stays stationary on ad collapse')
  assert.ok(out.afterCollapse.syncSent >= 1, 'syncs anchored scroll_to when kernel packet lags behind viewer')
  assert.equal(out.afterAcc.y, 1320, 'in-viewport lower expansion does not falsely shift scrollY')
  assert.equal(out.afterAcc.top, out.afterAcc.beforeAccTop)
  assert.equal(out.optAfter.y, 1320, 'html overflow-anchor: none opt-out does not anchor')
  assert.equal(out.optAfter.top, out.optAfter.beforeTop + 250, 'opt-out lets content shift like native Chrome')
  assert.equal(out.atTopAfter.y, 0, 'scrollY === 0 with scrollX > 0 does not vertically anchor')
  assert.equal(out.restAfter.y, 1450, 'at-rest above-the-fold expansion anchors scrollY in the same frame')
  assert.equal(out.restAfter.top, out.restAfter.beforeTop, 'at-rest visible paragraph stays stationary before Blink scroll reconcile arrives')
  assert.equal(out.restAfter.extraInputs, 0, 'at-rest anchoring does not echo scroll_to back to kernel')
})

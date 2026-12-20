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

    // 4. At-rest (not actively scrolling): above-the-fold expansion with unchanged kernel scroll anchors in the same frame,
    //    survives an interleaved non-shifting packet without snapping back, and confirms cleanly when Blink's scroll arrives.
    await r.apply({ ...base('d4', [0, 1200]), base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false, nodes: mkNodes() })
    await waitPainted()
    const win4 = r.frame.contentWindow, doc4 = r.frame.contentDocument
    const restBeforeTop = Math.round(doc4.getElementById('p14').getBoundingClientRect().top)
    const sentBeforeRest = sent.length
    await r.apply({ ...base('d4', [0, 1200]), base_sequence: 1, sequence: 2, reset: false, ops: [{ op: 'attr', id: 'n8', name: 'style', value: 'height:250px' }] })
    await wait(10)
    const restSeq2 = { y: Math.round(win4.scrollY), top: Math.round(doc4.getElementById('p14').getBoundingClientRect().top) }
    await r.apply({ ...base('d4', [0, 1200]), base_sequence: 2, sequence: 3, reset: false, ops: [{ op: 'attr', id: 'n8', name: 'data-loaded', value: '1' }] })
    const restSeq3 = { y: Math.round(win4.scrollY), top: Math.round(doc4.getElementById('p14').getBoundingClientRect().top) }
    await r.apply({ ...base('d4', [0, 1450]), base_sequence: 3, sequence: 4, reset: false, ops: [] })
    const restSeq4 = { y: Math.round(win4.scrollY), top: Math.round(doc4.getElementById('p14').getBoundingClientRect().top) }
    const restAfter = { seq2: restSeq2, seq3: restSeq3, seq4: restSeq4, beforeTop: restBeforeTop, extraInputs: sent.length - sentBeforeRest }

    // 5. At-rest speculative anchor reconciles back to kernel scroll if Blink never confirms within the bounded window.
    await r.apply({ ...base('d5', [0, 1200]), base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false, nodes: mkNodes() })
    await waitPainted()
    const win5 = r.frame.contentWindow
    await r.apply({ ...base('d5', [0, 1200]), base_sequence: 1, sequence: 2, reset: false, ops: [{ op: 'attr', id: 'n8', name: 'style', value: 'height:250px' }] })
    const unconfirmedImmediateY = Math.round(win5.scrollY)
    await wait(240)
    const unconfirmedReconciledY = Math.round(win5.scrollY)

    // 6. Progressive continuation (snapshot_complete: false) at rest must NOT trigger speculative scroll anchoring.
    await r.apply({ ...base('d6', [0, 1200]), base_sequence: null, sequence: 1, reset: true, snapshot_complete: false, root: 'n1', page_wheel: false, nodes: mkNodes() })
    await waitPainted()
    const win6 = r.frame.contentWindow
    await r.apply({ ...base('d6', [0, 1200]), base_sequence: 1, sequence: 2, reset: false, snapshot_complete: false, ops: [{ op: 'attr', id: 'n8', name: 'style', value: 'height:250px' }] })
    const continuationY = Math.round(win6.scrollY)

    // 7. Nested scroll container: appending feed rows + scrolling the nested feed must NOT shift the outer root
    //    (at rest or in root-scroll cooldown), while an outer ad expanding above the feed still anchors the root.
    const mkNestedNodes = () => {
      const nodes = [
        { id: 'n1', parent: null, kind: 'document' },
        { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
        { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
        { id: 'n4', parent: 'n3', kind: 'element', tag: 'style', css: 'body{margin:0;width:800px}#ad{height:0;background:#faa}#sp{height:1200px}#feed{height:600px;overflow-y:auto;background:#eef}.row{height:80px;margin:0;padding:8px;box-sizing:border-box}#tail{height:1600px}' },
        { id: 'n5', parent: 'n2', kind: 'element', tag: 'body' },
        { id: 'n6', parent: 'n5', kind: 'element', tag: 'div', attrs: { id: 'ad' } },
        { id: 'n7', parent: 'n5', kind: 'element', tag: 'div', attrs: { id: 'sp' } },
        { id: 'n8', parent: 'n5', kind: 'element', tag: 'div', attrs: { id: 'feed' } },
        { id: 'n9', parent: 'n5', kind: 'element', tag: 'div', attrs: { id: 'tail' } },
      ]
      for (let i = 0; i < 20; i++) {
        nodes.push({ id: `n${100 + i}`, parent: 'n8', kind: 'element', tag: 'div', attrs: { class: 'row', id: `row${i}` } })
        nodes.push({ id: `n${200 + i}`, parent: `n${100 + i}`, kind: 'text', text: `Feed row ${i}` })
      }
      return nodes
    }
    const baseFeedChildren = Array.from({ length: 20 }, (_, i) => `n${100 + i}`)
    await r.apply({ ...base('d7', [0, 1250]), base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false, nodes: mkNestedNodes() })
    await waitPainted()
    const win7 = r.frame.contentWindow, doc7 = r.frame.contentDocument
    const sentBeforeNestedRest = sent.length
    await r.apply({
      ...base('d7', [0, 1250]),
      base_sequence: 1,
      sequence: 2,
      reset: false,
      ops: [
        { op: 'children', id: 'n8', children: [...baseFeedChildren, 'n120'], nodes: [{ id: 'n120', parent: 'n8', kind: 'element', tag: 'div', attrs: { class: 'row', id: 'row20' } }, { id: 'n220', parent: 'n120', kind: 'text', text: 'Feed row 20' }] },
        { op: 'scroll', id: 'n8', scroll: [0, 100] },
      ],
    })
    const nestedRest = { rootY: Math.round(win7.scrollY), feedTop: Math.round(doc7.getElementById('feed').scrollTop), extraInputs: sent.length - sentBeforeNestedRest }

    // Now enter root-scroll cooldown (scroll root to 1320), then append + scroll nested feed to 200.
    await scrollAndWait(doc7, win7, 0, 1320)
    const sentBeforeNestedCool = sent.length
    const feedOuterBefore = Math.round(doc7.getElementById('feed').getBoundingClientRect().top)
    await r.apply({
      ...base('d7', [0, 1320]),
      base_sequence: 2,
      sequence: 3,
      reset: false,
      ops: [
        { op: 'children', id: 'n8', children: [...baseFeedChildren, 'n120', 'n121'], nodes: [{ id: 'n121', parent: 'n8', kind: 'element', tag: 'div', attrs: { class: 'row', id: 'row21' } }, { id: 'n221', parent: 'n121', kind: 'text', text: 'Feed row 21' }] },
        { op: 'scroll', id: 'n8', scroll: [0, 200] },
      ],
    })
    const nestedCooldown = { rootY: Math.round(win7.scrollY), feedTop: Math.round(doc7.getElementById('feed').scrollTop), extraInputs: sent.length - sentBeforeNestedCool }

    // Outer ad above the nested feed expands by +250px while in cooldown -> root anchors to 1570 using feed's outer box.
    await r.apply({ ...base('d7', [0, 1570]), base_sequence: 3, sequence: 4, reset: false, ops: [{ op: 'attr', id: 'n6', name: 'style', value: 'height:250px' }] })
    const nestedOuterExpand = { rootY: Math.round(win7.scrollY), feedOuterTop: Math.round(doc7.getElementById('feed').getBoundingClientRect().top), feedOuterBefore }

    r.close()
    return { beforeTop, afterExpand, afterCollapse, afterAcc, optAfter, atTopAfter, restAfter, unconfirmedImmediateY, unconfirmedReconciledY, continuationY, nestedRest, nestedCooldown, nestedOuterExpand }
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
  assert.equal(out.restAfter.seq2.y, 1450, 'at-rest above-the-fold expansion anchors scrollY in the same frame')
  assert.equal(out.restAfter.seq2.top, out.restAfter.beforeTop, 'at-rest visible paragraph stays stationary on seq 2')
  assert.equal(out.restAfter.seq3.y, 1450, 'interleaved non-shifting packet must not snap back before Blink reconcile arrives')
  assert.equal(out.restAfter.seq3.top, out.restAfter.beforeTop, 'visible paragraph stays stationary across interleaved packet')
  assert.equal(out.restAfter.seq4.y, 1450, 'Blink reconciled scroll packet settles seamlessly at 1450')
  assert.equal(out.restAfter.seq4.top, out.restAfter.beforeTop)
  assert.equal(out.restAfter.extraInputs, 0, 'at-rest anchoring does not echo scroll_to back to kernel')
  assert.equal(out.unconfirmedImmediateY, 1450, 'speculative at-rest anchor initially holds 1450')
  assert.equal(out.unconfirmedReconciledY, 1200, 'unconfirmed speculative at-rest anchor reconciles back to kernel scroll after bounded timeout')
  assert.equal(out.continuationY, 1200, 'progressive continuation chunks at rest do not trigger speculative anchoring')
  assert.equal(out.nestedRest.feedTop, 100, 'nested feed scrolled to 100 at rest')
  assert.equal(out.nestedRest.rootY, 1250, 'nested feed scroll at rest must not shift outer root scrollY')
  assert.equal(out.nestedRest.extraInputs, 0, 'nested feed scroll at rest must not emit root scroll_to')
  assert.equal(out.nestedCooldown.feedTop, 200, 'nested feed scrolled to 200 during root cooldown')
  assert.equal(out.nestedCooldown.rootY, 1320, 'nested feed scroll during root cooldown must not shift outer root scrollY')
  assert.equal(out.nestedCooldown.extraInputs, 0, 'nested feed scroll during root cooldown must not echo bogus root scroll_to')
  assert.equal(out.nestedOuterExpand.rootY, 1570, 'outer ad expansion above nested feed still anchors root using feed outer box')
  assert.equal(out.nestedOuterExpand.feedOuterTop, out.nestedOuterExpand.feedOuterBefore, 'nested feed outer box stays stationary when outer ad expands')
})

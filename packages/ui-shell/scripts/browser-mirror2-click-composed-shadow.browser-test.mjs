// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: composed Shadow DOM click preservation (interactiveOf / sameInteractive /
// selecting / element mask guard) and flat-tree collectTexts in selectAll.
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

test('MP-08/MP-10 Row 1449: Shadow DOM click preservation, mask guard, and flat-tree selectAll', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{--mirror-frame-width:800px;--mirror-frame-height:600px;width:800px;height:600px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const sent = []
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), action => {
      sent.push(action)
      return Promise.resolve({ accepted: true })
    })
    await r.ready()
    await r.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 1, base_sequence: null, reset: true, css_width: 800, css_height: 600,
      device_scale_factor: 1, snapshot_complete: true, scroll: [0, 0], focused: null,
      root: 'n1',
      nodes: [
        { id: 'n1', kind: 'document', parent: null },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'body', parent: 'n2' },
        // 1) Web component button: light-DOM <span id="lbl1"> slotted into shadow <button><slot></slot></button>
        { id: 'n5', kind: 'element', tag: 'div', parent: 'n4', attrs: { id: 'btnHost' } },
        { id: 'n6', kind: 'shadow', parent: 'n5' },
        { id: 'n7', kind: 'element', tag: 'button', parent: 'n6', attrs: { id: 'shadowBtn' } },
        { id: 'n8', kind: 'element', tag: 'slot', parent: 'n7' },
        { id: 'n9', kind: 'element', tag: 'span', parent: 'n5', attrs: { id: 'lbl1' } },
        { id: 'n10', kind: 'text', parent: 'n9', text: 'Like' },
        // 2) Light-DOM <button> containing a Shadow DOM icon component
        { id: 'n11', kind: 'element', tag: 'button', parent: 'n4', attrs: { id: 'lightBtn' } },
        { id: 'n12', kind: 'element', tag: 'div', parent: 'n11', attrs: { id: 'iconHost' } },
        { id: 'n13', kind: 'shadow', parent: 'n12' },
        { id: 'n14', kind: 'element', tag: 'span', parent: 'n13', attrs: { id: 'ic1' } },
        { id: 'n15', kind: 'text', parent: 'n14', text: 'Icon1' },
        // 3) Second button (negative control for cross-button swap)
        { id: 'n16', kind: 'element', tag: 'button', parent: 'n4', attrs: { id: 'otherBtn' } },
        { id: 'n17', kind: 'element', tag: 'span', parent: 'n16', attrs: { id: 'otherLbl' } },
        { id: 'n18', kind: 'text', parent: 'n17', text: 'Other' },
        // 4) Shadow DOM mask wrapping <slot> with slotted light-DOM element
        { id: 'n19', kind: 'element', tag: 'div', parent: 'n4', attrs: { id: 'maskHost' } },
        { id: 'n20', kind: 'shadow', parent: 'n19' },
        { id: 'n21', kind: 'mask', tag: 'div', parent: 'n20', size: [100, 24] },
        { id: 'n22', kind: 'element', tag: 'span', parent: 'n19', attrs: { id: 'maskedSlotted' } },
        { id: 'n23', kind: 'text', parent: 'n22', text: 'SecretBtn' },
        // 5) Shadow DOM editing host with named slots, hidden fallbacks, unslotted light DOM, and masked slot
        { id: 'n30', kind: 'element', tag: 'div', parent: 'n4', attrs: { id: 'cardHost' } },
        { id: 'n31', kind: 'shadow', parent: 'n30' },
        { id: 'n32', kind: 'element', tag: 'div', parent: 'n31', attrs: { id: 'shadowEd', contenteditable: 'true' } },
        { id: 'n33', kind: 'element', tag: 'slot', parent: 'n32', attrs: { name: 'a' } },
        { id: 'n34', kind: 'text', parent: 'n33', text: 'FallbackA' },
        { id: 'n35', kind: 'element', tag: 'span', parent: 'n32' },
        { id: 'n36', kind: 'text', parent: 'n35', text: 'Mid' },
        { id: 'n37', kind: 'element', tag: 'slot', parent: 'n32', attrs: { name: 'b' } },
        { id: 'n38', kind: 'text', parent: 'n37', text: 'FallbackB' },
        { id: 'n39', kind: 'mask', tag: 'div', parent: 'n32', size: [80, 20] },
        { id: 'n40', kind: 'element', tag: 'span', parent: 'n30', attrs: { slot: 'b' } },
        { id: 'n41', kind: 'text', parent: 'n40', text: 'Second' },
        { id: 'n42', kind: 'element', tag: 'span', parent: 'n30' },
        { id: 'n43', kind: 'text', parent: 'n42', text: 'Hidden' },
        { id: 'n44', kind: 'element', tag: 'span', parent: 'n30', attrs: { slot: 'a' } },
        { id: 'n45', kind: 'text', parent: 'n44', text: 'First' },
        { id: 'n46', kind: 'element', tag: 'span', parent: 'n30', attrs: { slot: 'secret' } },
        { id: 'n47', kind: 'text', parent: 'n46', text: 'VaultSecret' },
      ],
      ops: [], resources: [], tiles: [],
    })
    const doc = r.frame.contentDocument
    const view = r.frame.contentWindow
    r.dom.get('n21').appendChild(doc.createElement('slot'))
    const secretSlot = doc.createElement('slot')
    secretSlot.setAttribute('name', 'secret')
    r.dom.get('n39').appendChild(secretSlot)

    const flush = () => new Promise(res => setTimeout(res, 20))
    const fireClick = (el, opts = {}) => {
      const box = el.getBoundingClientRect()
      const cx = box.left + Math.max(1, box.width / 2), cy = box.top + Math.max(1, box.height / 2)
      el.dispatchEvent(new view.PointerEvent('pointerdown', { bubbles: true, composed: true, button: 0, buttons: 1, pointerId: 1, clientX: cx, clientY: cy, ...opts }))
      el.dispatchEvent(new view.PointerEvent('pointerup', { bubbles: true, composed: true, button: 0, buttons: 0, pointerId: 1, clientX: cx, clientY: cy, ...opts }))
      el.dispatchEvent(new view.MouseEvent('click', { bubbles: true, composed: true, button: 0, detail: 1, clientX: cx, clientY: cy, ...opts }))
    }

    // Case 1: slotted label inside shadow <button> swapped between pointerdown and click
    const lbl1 = r.dom.get('n9')
    const b1 = lbl1.getBoundingClientRect()
    lbl1.dispatchEvent(new view.PointerEvent('pointerdown', { bubbles: true, composed: true, button: 0, buttons: 1, pointerId: 1, clientX: b1.left + 2, clientY: b1.top + 2 }))
    await r.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 2, base_sequence: 1, reset: false, css_width: 800, css_height: 600,
      device_scale_factor: 1, snapshot_complete: true, scroll: [0, 0], focused: null,
      ops: [{ op: 'children', id: 'n5', children: ['n6', 'n50'], nodes: [
        { id: 'n50', kind: 'element', tag: 'span', parent: 'n5', attrs: { id: 'lbl2' } },
        { id: 'n51', kind: 'text', parent: 'n50', text: 'Liked' },
      ] }],
      resources: [], tiles: [],
    })
    const lbl2 = r.dom.get('n50')
    lbl2.dispatchEvent(new view.PointerEvent('pointerup', { bubbles: true, composed: true, button: 0, buttons: 0, pointerId: 1, clientX: b1.left + 2, clientY: b1.top + 2 }))
    lbl2.dispatchEvent(new view.MouseEvent('click', { bubbles: true, composed: true, button: 0, detail: 1, clientX: b1.left + 2, clientY: b1.top + 2 }))
    await flush()
    const case1Clicks = sent.filter(a => a.kind === 'click').map(a => a.node_id)
    sent.length = 0

    // Case 2: Shadow DOM icon inside light <button> swapped between pointerdown and click
    const ic1 = r.dom.get('n14')
    const b2 = ic1.getBoundingClientRect()
    ic1.dispatchEvent(new view.PointerEvent('pointerdown', { bubbles: true, composed: true, button: 0, buttons: 1, pointerId: 2, clientX: b2.left + 2, clientY: b2.top + 2 }))
    await r.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 3, base_sequence: 2, reset: false, css_width: 800, css_height: 600,
      device_scale_factor: 1, snapshot_complete: true, scroll: [0, 0], focused: null,
      ops: [{ op: 'children', id: 'n13', children: ['n52'], nodes: [
        { id: 'n52', kind: 'element', tag: 'span', parent: 'n13', attrs: { id: 'ic2' } },
        { id: 'n53', kind: 'text', parent: 'n52', text: 'Icon2' },
      ] }],
      resources: [], tiles: [],
    })
    const ic2 = r.dom.get('n52')
    ic2.dispatchEvent(new view.PointerEvent('pointerup', { bubbles: true, composed: true, button: 0, buttons: 0, pointerId: 2, clientX: b2.left + 2, clientY: b2.top + 2 }))
    ic2.dispatchEvent(new view.MouseEvent('click', { bubbles: true, composed: true, button: 0, detail: 1, clientX: b2.left + 2, clientY: b2.top + 2 }))
    await flush()
    const case2Clicks = sent.filter(a => a.kind === 'click').map(a => a.node_id)
    sent.length = 0

    // Case 3 (negative control): child removed from #lightBtn, click lands on DIFFERENT #otherBtn -> must drop
    const b3 = ic2.getBoundingClientRect()
    ic2.dispatchEvent(new view.PointerEvent('pointerdown', { bubbles: true, composed: true, button: 0, buttons: 1, pointerId: 3, clientX: b3.left + 2, clientY: b3.top + 2 }))
    await r.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 4, base_sequence: 3, reset: false, css_width: 800, css_height: 600,
      device_scale_factor: 1, snapshot_complete: true, scroll: [0, 0], focused: null,
      ops: [{ op: 'children', id: 'n13', children: [], nodes: [] }],
      resources: [], tiles: [],
    })
    const otherLbl = r.dom.get('n17')
    otherLbl.dispatchEvent(new view.PointerEvent('pointerup', { bubbles: true, composed: true, button: 0, buttons: 0, pointerId: 3, clientX: b3.left + 2, clientY: b3.top + 2 }))
    otherLbl.dispatchEvent(new view.MouseEvent('click', { bubbles: true, composed: true, button: 0, detail: 1, clientX: b3.left + 2, clientY: b3.top + 2 }))
    await flush()
    const case3Clicks = sent.filter(a => a.kind === 'click').map(a => a.node_id)
    sent.length = 0

    // Case 4: clicking slotted label inside shadow <button> while text selection overlaps it must NOT be suppressed by selecting()
    const sel = doc.getSelection()
    sel.removeAllRanges()
    const rng = doc.createRange()
    rng.selectNodeContents(r.dom.get('n50'))
    sel.addRange(rng)
    fireClick(r.dom.get('n50'))
    await flush()
    const case4Clicks = sent.filter(a => a.kind === 'click').map(a => a.node_id)
    sel.removeAllRanges()
    sent.length = 0

    // Case 5: clicking light-DOM element slotted into Shadow DOM mask must NOT forward click
    fireClick(r.dom.get('n22'))
    await flush()
    const case5Clicks = sent.filter(a => a.kind === 'click').map(a => a.node_id)
    sent.length = 0

    // Case 6: selectAll on Shadow DOM editing host follows flat tree (slot[name=a]=First -> Mid -> slot[name=b]=Second), skipping fallbacks, unslotted Hidden, and masked VaultSecret
    r.selectAll('n32')
    await flush()
    const case6Selection = sent.find(a => a.kind === 'selection') ?? null

    return { case1Clicks, case2Clicks, case3Clicks, case4Clicks, case5Clicks, case6Selection }
  })

  assert.deepEqual(out.case1Clicks, ['n50'], 'click after slotted label swap inside shadow <button> must forward')
  assert.deepEqual(out.case2Clicks, ['n52'], 'click after shadow icon swap inside light <button> must forward')
  assert.deepEqual(out.case3Clicks, [], 'click landing on a different button after press removal must still drop')
  assert.deepEqual(out.case4Clicks, ['n50'], 'click on slotted label inside shadow <button> must not be dropped when text selection overlaps it')
  assert.deepEqual(out.case5Clicks, [], 'click on light-DOM element slotted inside Shadow DOM mask must be dropped')
  assert.equal(out.case6Selection?.anchor_id, 'n45', 'selectAll inside Shadow DOM host must start at slot[name="a"] assigned text (First), not FallbackA')
  assert.equal(out.case6Selection?.focus_id, 'n41', 'selectAll inside Shadow DOM host must end at slot[name="b"] assigned text (Second), skipping Hidden and masked VaultSecret')
})

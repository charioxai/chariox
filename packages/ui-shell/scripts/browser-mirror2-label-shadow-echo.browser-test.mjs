// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: label checkbox/radio echo and label focus walk composed Shadow DOM
// ancestors (assignedSlot + ShadowRoot.host), and editingHostOf walks assignedSlot without crossing ShadowRoot.host.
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

test('MP-08/MP-10 Row 1449: clicking Shadow DOM icon or slotted span inside <label> echoes checkbox/focus', async t => {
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
    let releaseReply = null
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), action => new Promise(resolve => {
      sent.push(action)
      if (action.kind === 'click') releaseReply = () => resolve({ accepted: true })
      else resolve({ accepted: true })
    }))
    await r.ready()
    const nodes = [
      { id: 'n1', kind: 'document', parent: null },
      { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
      { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
      { id: 'n4', kind: 'element', tag: 'style', parent: 'n3', css: 'body{margin:10px}label{display:block;margin:8px 0}' },
      { id: 'n5', kind: 'element', tag: 'body', parent: 'n2' },
      // 1) <label> wrapping a custom icon element with a Shadow DOM <span> + checkbox
      { id: 'n6', kind: 'element', tag: 'label', parent: 'n5', attrs: { id: 'lbl1' } },
      { id: 'n7', kind: 'element', tag: 'input', parent: 'n6', attrs: { id: 'cb1', type: 'checkbox' }, form: { value: 'on', checked: false, selected_index: -1 } },
      { id: 'n8', kind: 'element', tag: 'div', parent: 'n6', attrs: { id: 'iconHost' } },
      { id: 'n9', kind: 'shadow', parent: 'n8' },
      { id: 'n10', kind: 'element', tag: 'span', parent: 'n9', attrs: { id: 'shadowIcon' } },
      { id: 'n11', kind: 'text', parent: 'n10', text: 'Toggle' },
      // 2) Shadow DOM <label> wrapping <slot> + text input
      { id: 'n12', kind: 'element', tag: 'div', parent: 'n5', attrs: { id: 'fieldHost' } },
      { id: 'n13', kind: 'shadow', parent: 'n12' },
      { id: 'n14', kind: 'element', tag: 'label', parent: 'n13', attrs: { id: 'lbl2' } },
      { id: 'n15', kind: 'element', tag: 'slot', parent: 'n14' },
      { id: 'n16', kind: 'element', tag: 'input', parent: 'n14', attrs: { id: 'txt2', type: 'text' }, form: { value: '', checked: false, selected_index: -1 } },
      { id: 'n17', kind: 'element', tag: 'span', parent: 'n12', attrs: { id: 'slottedText' } },
      { id: 'n18', kind: 'text', parent: 'n17', text: 'Email' },
      // 3) Shadow DOM contenteditable wrapper around <slot> with slotted light-DOM text
      { id: 'n19', kind: 'element', tag: 'div', parent: 'n5', attrs: { id: 'edHost' } },
      { id: 'n20', kind: 'shadow', parent: 'n19' },
      { id: 'n21', kind: 'element', tag: 'div', parent: 'n20', attrs: { id: 'edBox', contenteditable: 'true' } },
      { id: 'n22', kind: 'element', tag: 'slot', parent: 'n21' },
      { id: 'n23', kind: 'element', tag: 'span', parent: 'n19', attrs: { id: 'slottedEd' } },
      { id: 'n24', kind: 'text', parent: 'n23', text: 'editable' },
      // 4) Negative control: non-editable ShadowRoot inside a contenteditable outer host must NOT inherit editingHost
      { id: 'n25', kind: 'element', tag: 'div', parent: 'n5', attrs: { id: 'outerCe', contenteditable: 'true' } },
      { id: 'n26', kind: 'element', tag: 'div', parent: 'n25', attrs: { id: 'ceShadowHost' } },
      { id: 'n27', kind: 'shadow', parent: 'n26' },
      { id: 'n28', kind: 'element', tag: 'span', parent: 'n27', attrs: { id: 'shadowInner' } },
      { id: 'n29', kind: 'text', parent: 'n28', text: 'isolated' },
      // 5) Light-DOM contenteditable wrapping a host with a non-editable ShadowRoot <slot>
      { id: 'n30', kind: 'element', tag: 'div', parent: 'n5', attrs: { id: 'lightCe', contenteditable: 'true' } },
      { id: 'n31', kind: 'element', tag: 'div', parent: 'n30', attrs: { id: 'passHost' } },
      { id: 'n32', kind: 'shadow', parent: 'n31' },
      { id: 'n33', kind: 'element', tag: 'slot', parent: 'n32' },
      { id: 'n34', kind: 'element', tag: 'span', parent: 'n31', attrs: { id: 'lightSlotted' } },
      { id: 'n35', kind: 'text', parent: 'n34', text: 'light-editable' },
    ]
    await r.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 1, base_sequence: null, reset: true, css_width: 800, css_height: 600,
      device_scale_factor: 1, snapshot_complete: true, scroll: [0, 0], focused: null,
      root: 'n1', nodes, ops: [], resources: [], tiles: [],
    })
    const doc = r.frame.contentDocument
    const view = r.frame.contentWindow
    const cb1 = doc.getElementById('cb1')
    const shadowIcon = doc.getElementById('iconHost').shadowRoot.getElementById('shadowIcon')
    const fieldShadow = doc.getElementById('fieldHost').shadowRoot
    const txt2 = fieldShadow.getElementById('txt2')
    const slottedText = doc.getElementById('slottedText')
    const edShadow = doc.getElementById('edHost').shadowRoot
    const edBox = edShadow.getElementById('edBox')
    const slottedEd = doc.getElementById('slottedEd')

    // 1) Click Shadow DOM #shadowIcon inside <label>: checkbox must locally echo checked=true immediately
    // and hold against an in-flight stale form op (checked: false).
    const r1 = shadowIcon.getBoundingClientRect()
    shadowIcon.dispatchEvent(new view.PointerEvent('pointerdown', { button: 0, bubbles: true, composed: true, cancelable: true, clientX: r1.x + 4, clientY: r1.y + 4 }))
    shadowIcon.dispatchEvent(new view.MouseEvent('click', { button: 0, bubbles: true, composed: true, cancelable: true, clientX: r1.x + 4, clientY: r1.y + 4 }))
    const cb1Echoed = cb1.checked
    await r.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 2, base_sequence: 1, reset: false, css_width: 800, css_height: 600,
      device_scale_factor: 1, snapshot_complete: true, scroll: [0, 0], focused: null,
      ops: [{ op: 'form', id: 'n7', form: { value: 'on', checked: false, selected_index: -1 } }], resources: [], tiles: [],
    })
    const cb1HeldDuringInFlight = cb1.checked
    releaseReply?.()

    // 2) Click slotted #slottedText inside Shadow DOM <label>: txt2 must receive local focus!
    const r2 = slottedText.getBoundingClientRect()
    slottedText.dispatchEvent(new view.PointerEvent('pointerdown', { button: 0, bubbles: true, composed: true, cancelable: true, clientX: r2.x + 4, clientY: r2.y + 4 }))
    slottedText.dispatchEvent(new view.MouseEvent('click', { button: 0, bubbles: true, composed: true, cancelable: true, clientX: r2.x + 4, clientY: r2.y + 4 }))
    const txt2Focused = fieldShadow.activeElement === txt2
    releaseReply?.()

    // 3) Check editingHostOf on slotted light-DOM element inside Shadow DOM contenteditable wrapper
    const edHostFound = r.editingHostOf(slottedEd) === edBox
    const edTextFound = r.editingHostOf(slottedEd.firstChild) === edBox
    const shadowInner = doc.getElementById('ceShadowHost').shadowRoot.getElementById('shadowInner')
    const isolatedNull = r.editingHostOf(shadowInner) === null
    const lightCe = doc.getElementById('lightCe')
    const lightSlotted = doc.getElementById('lightSlotted')
    const lightHostFound = r.editingHostOf(lightSlotted) === lightCe

    r.close()
    return { cb1Echoed, cb1HeldDuringInFlight, txt2Focused, edHostFound, edTextFound, isolatedNull, lightHostFound }
  })

  assert.equal(out.cb1Echoed, true, 'clicking Shadow DOM span inside <label> must echo checkbox checked=true')
  assert.equal(out.cb1HeldDuringInFlight, true, 'checkedHold must protect checkbox echo against in-flight stale form op')
  assert.equal(out.txt2Focused, true, 'clicking slotted span inside Shadow DOM <label> must locally focus labeled input')
  assert.equal(out.edHostFound, true, 'editingHostOf(slottedElement) must resolve Shadow DOM contenteditable ancestor via assignedSlot')
  assert.equal(out.edTextFound, true, 'editingHostOf(slottedTextNode) must resolve Shadow DOM contenteditable ancestor via assignedSlot')
  assert.equal(out.isolatedNull, true, 'editingHostOf must NOT cross ShadowRoot.host into outer contenteditable')
  assert.equal(out.lightHostFound, true, 'editingHostOf must still reach light-DOM contenteditable across a non-editable pass-through slot')
})

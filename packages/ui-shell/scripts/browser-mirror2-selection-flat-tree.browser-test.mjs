// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: viewer elementBoundSelection walks the flat composed tree (ShadowRoot +
// assigned slot nodes / empty-slot fallback, skipping unslotted light DOM and masked slots), and
// isMaskedNode/rangeIntersectsMask/editableCaretAction follow assignedSlot across Shadow boundaries.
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

test('MP-08/MP-10 Row 1449: flat-tree elementBoundSelection and slotted Shadow DOM mask guards', async t => {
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
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), () => Promise.resolve({ accepted: true }))
    await r.ready()
    let seq = 0
    const applyNodes = async extraNodes => {
      seq += 1
      await r.apply({
        wire: 2, subscription_id: 's1', tab_id: 't1', generation: seq, document_id: `d${seq}`,
        sequence: 1, base_sequence: null, reset: true, css_width: 800, css_height: 600,
        device_scale_factor: 1, snapshot_complete: true, scroll: [0, 0], focused: null,
        root: 'n1',
        nodes: [
          { id: 'n1', kind: 'document', parent: null },
          { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
          { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
          { id: 'n4', kind: 'element', tag: 'body', parent: 'n2' },
          ...extraNodes,
        ],
        ops: [], resources: [], tiles: [],
      })
      return r.frame.contentDocument
    }

    // 1) Named slots reordered + slot fallback + unslotted light DOM + empty slot fallback
    // n19=First, n9=Middle, n15=Second, n17=Hidden, n13=FallbackEmpty, n7=FallbackA, n11=FallbackB
    const doc1 = await applyNodes([
      { id: 'n5', kind: 'element', tag: 'div', parent: 'n4' },
      { id: 'n6', kind: 'shadow', parent: 'n5' },
      { id: 'n20', kind: 'element', tag: 'slot', parent: 'n6', attrs: { name: 'a' } },
      { id: 'n7', kind: 'text', parent: 'n20', text: 'FallbackA' },
      { id: 'n8', kind: 'element', tag: 'span', parent: 'n6' },
      { id: 'n9', kind: 'text', parent: 'n8', text: 'Middle' },
      { id: 'n10', kind: 'element', tag: 'slot', parent: 'n6', attrs: { name: 'b' } },
      { id: 'n11', kind: 'text', parent: 'n10', text: 'FallbackB' },
      { id: 'n12', kind: 'element', tag: 'slot', parent: 'n6', attrs: { name: 'empty' } },
      { id: 'n13', kind: 'text', parent: 'n12', text: 'FallbackEmpty' },
      { id: 'n14', kind: 'element', tag: 'span', parent: 'n5', attrs: { slot: 'b' } },
      { id: 'n15', kind: 'text', parent: 'n14', text: 'Second' },
      { id: 'n16', kind: 'element', tag: 'span', parent: 'n5' },
      { id: 'n17', kind: 'text', parent: 'n16', text: 'Hidden' },
      { id: 'n18', kind: 'element', tag: 'span', parent: 'n5', attrs: { slot: 'a' } },
      { id: 'n19', kind: 'text', parent: 'n18', text: 'First' },
    ])
    const rangeAll = doc1.createRange()
    rangeAll.selectNodeContents(doc1.body)
    const case1 = r.elementBoundSelection(doc1, rangeAll, 'forward')

    // 1b) Same without empty fallback slot: last must be n15 (Second), NOT n17 (Hidden) or n19 (First)
    const doc1b = await applyNodes([
      { id: 'n5', kind: 'element', tag: 'div', parent: 'n4' },
      { id: 'n6', kind: 'shadow', parent: 'n5' },
      { id: 'n20', kind: 'element', tag: 'slot', parent: 'n6', attrs: { name: 'a' } },
      { id: 'n7', kind: 'text', parent: 'n20', text: 'FallbackA' },
      { id: 'n8', kind: 'element', tag: 'span', parent: 'n6' },
      { id: 'n9', kind: 'text', parent: 'n8', text: 'Middle' },
      { id: 'n10', kind: 'element', tag: 'slot', parent: 'n6', attrs: { name: 'b' } },
      { id: 'n11', kind: 'text', parent: 'n10', text: 'FallbackB' },
      { id: 'n14', kind: 'element', tag: 'span', parent: 'n5', attrs: { slot: 'b' } },
      { id: 'n15', kind: 'text', parent: 'n14', text: 'Second' },
      { id: 'n16', kind: 'element', tag: 'span', parent: 'n5' },
      { id: 'n17', kind: 'text', parent: 'n16', text: 'Hidden' },
      { id: 'n18', kind: 'element', tag: 'span', parent: 'n5', attrs: { slot: 'a' } },
      { id: 'n19', kind: 'text', parent: 'n18', text: 'First' },
    ])
    const range1b = doc1b.createRange()
    range1b.selectNodeContents(doc1b.body)
    const case1b = r.elementBoundSelection(doc1b, range1b, 'forward')

    // 2) Shadow DOM mask wrapping <slot> + slotted light DOM secret
    const doc2 = await applyNodes([
      { id: 'n5', kind: 'element', tag: 'div', parent: 'n4' },
      { id: 'n6', kind: 'shadow', parent: 'n5' },
      { id: 'n7', kind: 'mask', tag: 'div', parent: 'n6', size: [100, 24] },
      { id: 'n8', kind: 'element', tag: 'span', parent: 'n5' },
      { id: 'n9', kind: 'text', parent: 'n8', text: 'VaultSecret' },
    ])
    r.dom.get('n7').appendChild(doc2.createElement('slot'))
    const slottedSecret = r.dom.get('n8')
    const secretText = r.dom.get('n9')
    const range2 = doc2.createRange()
    range2.selectNodeContents(doc2.body)
    const case2ElementBound = r.elementBoundSelection(doc2, range2, 'forward')
    const case2IsMasked = r.isMaskedNode(slottedSecret)
    const sel2 = doc2.getSelection()
    sel2.removeAllRanges()
    const sr2 = doc2.createRange()
    sr2.setStart(secretText, 0)
    sr2.setEnd(secretText, 5)
    sel2.addRange(sr2)
    const case2Context = r.contextSelectionText(doc2, slottedSecret)

    // 3) Light-DOM mask slotted into a ShadowRoot <slot>: selection inside ShadowRoot spanning <slot>
    const doc3 = await applyNodes([
      { id: 'n5', kind: 'element', tag: 'div', parent: 'n4' },
      { id: 'n6', kind: 'shadow', parent: 'n5' },
      { id: 'n7', kind: 'element', tag: 'span', parent: 'n6' },
      { id: 'n8', kind: 'text', parent: 'n7', text: 'Before' },
      { id: 'n9', kind: 'element', tag: 'slot', parent: 'n6' },
      { id: 'n10', kind: 'element', tag: 'span', parent: 'n6' },
      { id: 'n11', kind: 'text', parent: 'n10', text: 'After' },
      { id: 'n12', kind: 'mask', tag: 'div', parent: 'n5', size: [80, 20] },
      { id: 'n13', kind: 'mask', tag: 'div', parent: 'n4', size: [80, 20] },
    ])
    const ssr = r.dom.get('n6')
    const tBefore = r.dom.get('n8')
    const tAfter = r.dom.get('n11')
    const rangeSpanSlot = doc3.createRange()
    rangeSpanSlot.setStart(tBefore, 0)
    rangeSpanSlot.setEnd(tAfter, 5)
    const case3IntersectsSlottedMask = r.rangeIntersectsMask(rangeSpanSlot, ssr)
    const rangeBeforeSlot = doc3.createRange()
    rangeBeforeSlot.setStart(tBefore, 0)
    rangeBeforeSlot.setEnd(tBefore, 6)
    const case3BeforeSlot = r.rangeIntersectsMask(rangeBeforeSlot, ssr)

    // 4) Mid-host range [host, 1] -> [host, 2] selects only the second slotted child
    const doc4 = await applyNodes([
      { id: 'n5', kind: 'element', tag: 'div', parent: 'n4' },
      { id: 'n6', kind: 'shadow', parent: 'n5' },
      { id: 'n7', kind: 'element', tag: 'slot', parent: 'n6' },
      { id: 'n8', kind: 'element', tag: 'span', parent: 'n5' },
      { id: 'n9', kind: 'text', parent: 'n8', text: 'Zero' },
      { id: 'n10', kind: 'element', tag: 'span', parent: 'n5' },
      { id: 'n11', kind: 'text', parent: 'n10', text: 'One' },
      { id: 'n12', kind: 'element', tag: 'span', parent: 'n5' },
      { id: 'n13', kind: 'text', parent: 'n12', text: 'Two' },
    ])
    const dhost = r.dom.get('n5')
    const range4 = doc4.createRange()
    range4.setStart(dhost, 1)
    range4.setEnd(dhost, 2)
    const case4 = r.elementBoundSelection(doc4, range4, 'forward')

    // 4b) Partial host ranges when named slots reorder light children ([slot=b "B", slot=a "A"] rendered a, Mid, b)
    const doc4b = await applyNodes([
      { id: 'n20', kind: 'element', tag: 'span', parent: 'n4' },
      { id: 'n21', kind: 'text', parent: 'n20', text: 'Pre' },
      { id: 'n5', kind: 'element', tag: 'div', parent: 'n4' },
      { id: 'n6', kind: 'shadow', parent: 'n5' },
      { id: 'n7', kind: 'element', tag: 'slot', parent: 'n6', attrs: { name: 'a' } },
      { id: 'n8', kind: 'element', tag: 'span', parent: 'n6' },
      { id: 'n9', kind: 'text', parent: 'n8', text: 'Mid' },
      { id: 'n10', kind: 'element', tag: 'slot', parent: 'n6', attrs: { name: 'b' } },
      { id: 'n11', kind: 'element', tag: 'span', parent: 'n5', attrs: { slot: 'b' } },
      { id: 'n12', kind: 'text', parent: 'n11', text: 'B' },
      { id: 'n13', kind: 'element', tag: 'span', parent: 'n5', attrs: { slot: 'a' } },
      { id: 'n14', kind: 'text', parent: 'n13', text: 'A' },
      { id: 'n22', kind: 'element', tag: 'span', parent: 'n4' },
      { id: 'n23', kind: 'text', parent: 'n22', text: 'Post' },
    ])
    const rhost = r.dom.get('n5')
    const range4bFirst = doc4b.createRange()
    range4bFirst.setStart(rhost, 0)
    range4bFirst.setEnd(rhost, 1)
    const case4bFirst = r.elementBoundSelection(doc4b, range4bFirst, 'forward')
    const range4bSecond = doc4b.createRange()
    range4bSecond.setStart(rhost, 1)
    range4bSecond.setEnd(rhost, 2)
    const case4bSecond = r.elementBoundSelection(doc4b, range4bSecond, 'forward')
    const range4bToPost = doc4b.createRange()
    range4bToPost.setStart(rhost, 1)
    range4bToPost.setEnd(r.dom.get('n23'), 4)
    const case4bToPost = r.elementBoundSelection(doc4b, range4bToPost, 'forward')
    const range4bFromPre = doc4b.createRange()
    range4bFromPre.setStart(r.dom.get('n21'), 0)
    range4bFromPre.setEnd(rhost, 1)
    const case4bFromPre = r.elementBoundSelection(doc4b, range4bFromPre, 'forward')

    // 5) Editable caret inside light-DOM contenteditable slotted into a Shadow DOM mask
    const doc5 = await applyNodes([
      { id: 'n5', kind: 'element', tag: 'div', parent: 'n4', attrs: { contenteditable: 'true' } },
      { id: 'n6', kind: 'element', tag: 'div', parent: 'n5' },
      { id: 'n7', kind: 'shadow', parent: 'n6' },
      { id: 'n8', kind: 'mask', tag: 'div', parent: 'n7', size: [100, 24] },
      { id: 'n9', kind: 'element', tag: 'span', parent: 'n6' },
      { id: 'n10', kind: 'text', parent: 'n9', text: 'MaskedEdit' },
    ])
    r.dom.get('n8').appendChild(doc5.createElement('slot'))
    r.dom.get('n5').focus()
    const sel5 = doc5.getSelection()
    sel5.collapse(r.dom.get('n10'), 3)
    const case5Caret = r.editableCaretAction(doc5)

    return { case1, case1b, case2ElementBound, case2IsMasked, case2Context, case3IntersectsSlottedMask, case3BeforeSlot, case4, case4bFirst, case4bSecond, case4bToPost, case4bFromPre, case5Caret }
  })

  assert.equal(out.case1?.anchor_id, 'n19', 'flat-tree Ctrl+A must start at slot[name="a"] assigned text (First), not fallback/middle')
  assert.equal(out.case1?.focus_id, 'n13', 'flat-tree Ctrl+A must include empty slot fallback (FallbackEmpty) at end')
  assert.equal(out.case1b?.anchor_id, 'n19', 'flat-tree Ctrl+A must start at slot[name="a"] assigned text (First)')
  assert.equal(out.case1b?.focus_id, 'n15', 'flat-tree Ctrl+A must end at slot[name="b"] assigned text (Second), skipping unslotted light DOM')
  assert.equal(out.case2ElementBound, null, 'elementBoundSelection must not select light DOM slotted inside a Shadow DOM mask')
  assert.equal(out.case2IsMasked, true, 'isMaskedNode must detect Shadow DOM mask via assignedSlot')
  assert.equal(out.case2Context, '', 'contextSelectionText must return empty string for slotted text under a Shadow DOM mask')
  assert.equal(out.case3IntersectsSlottedMask, true, 'rangeIntersectsMask must detect light-DOM mask slotted into a ShadowRoot <slot>')
  assert.equal(out.case3BeforeSlot, false, 'rangeIntersectsMask must not false-positive before the slotted mask')
  assert.equal(out.case4?.anchor_id, 'n11', 'mid-host range [host, 1..2] must start at child 1 (One)')
  assert.equal(out.case4?.focus_id, 'n11', 'mid-host range [host, 1..2] must end at child 1 (One)')
  assert.equal(out.case4bFirst?.anchor_id, 'n12', 'reordered-slot [host, 0..1] must select B even though slot[name="a"] visits A first')
  assert.equal(out.case4bFirst?.focus_id, 'n12', 'reordered-slot [host, 0..1] must end at B')
  assert.equal(out.case4bSecond?.anchor_id, 'n14', 'reordered-slot [host, 1..2] must select only A (not Mid or B)')
  assert.equal(out.case4bSecond?.focus_id, 'n14', 'reordered-slot [host, 1..2] must end at A')
  assert.equal(out.case4bToPost?.anchor_id, 'n14', 'reordered-slot [host, 1..Post] must start at A')
  assert.equal(out.case4bToPost?.focus_id, 'n23', 'reordered-slot [host, 1..Post] must continue past host to Post')
  assert.equal(out.case4bFromPre?.anchor_id, 'n21', 'reordered-slot [Pre..host, 1] must start at Pre')
  assert.equal(out.case4bFromPre?.focus_id, 'n12', 'reordered-slot [Pre..host, 1] must include B while skipping excluded A')
  assert.equal(out.case5Caret, null, 'editableCaretAction must not sync carets inside light DOM slotted through a Shadow DOM mask')
})

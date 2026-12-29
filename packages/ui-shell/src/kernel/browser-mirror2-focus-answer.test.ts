// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { JSDOM } from 'jsdom'
import { BrowserMirror2Renderer } from './browser-mirror2.js'

const wait = (ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms))
type Step = { kind: string; node_id?: string; anchor_id?: string; text?: string; key?: string }
type Kernel = { live: string | null; text: Record<string, string>; react: (step: Step) => void; refuse: (step: Step) => boolean }

/** The real page code against a kernel that takes the inputs in order: letters go to the field that has the focus there. */
async function bench(answers: boolean, run: (b: {
  kernel: Kernel; renderer: any; el: (id: string) => HTMLInputElement; active: () => string; type: (text: string) => void
  packet: (sequence: number, focused: string | null, caret?: number) => Record<string, unknown>
}) => Promise<void>, latency = 60): Promise<void> {
  const dom = new JSDOM('<!doctype html><body><input id="n2"/><input id="n3"/><input id="n4"/><div id="n5" contenteditable="true" tabindex="0">hello</div></body>', { pretendToBeVisual: true })
  const doc = dom.window.document
  doc.elementFromPoint = () => null
  dom.window.scrollTo = () => {}
  ;(globalThis as any).MouseEvent ??= dom.window.MouseEvent
  const frame: any = { style: {}, dataset: {}, setAttribute() {}, removeAttribute() {}, remove() {}, addEventListener() {}, removeEventListener() {}, contentWindow: dom.window, contentDocument: doc, ownerDocument: { activeElement: null, querySelector: () => null } }
  frame.ownerDocument.activeElement = frame
  Object.defineProperty(dom.window, 'frameElement', { value: frame, configurable: true })
  const container: any = { ownerDocument: { createElement: () => frame, addEventListener() {}, removeEventListener() {}, defaultView: { addEventListener() {}, removeEventListener() {} } }, children: [], append() {}, toggleAttribute() {}, contains: () => true, dispatchEvent: () => true }
  const kernel: Kernel = { live: 'n2', text: { n2: 'mail', n3: 'anna', n4: 'berta', n5: '' }, react: () => {}, refuse: () => false }
  let chain = Promise.resolve()
  const renderer: any = new BrowserMirror2Renderer(container, (async (step: Step, _epoch: unknown, written?: () => void) => {
    written?.()
    const done = chain.then(async () => {
      await wait(5)
      if (kernel.refuse(step)) return { refused: true, live: kernel.live }
      if (step.kind === 'focus' || step.kind === 'click') kernel.live = step.node_id!
      else if (step.kind === 'selection') kernel.live = step.anchor_id === 'n6' ? 'n5' : step.anchor_id!
      else if (step.kind === 'text' && kernel.live) kernel.text[kernel.live] += step.text
      else if (step.kind === 'key' && step.key!.length === 1 && kernel.live) kernel.text[kernel.live] += step.key
      kernel.react(step)
      return { refused: false, live: kernel.live }
    })
    chain = done.then(() => {})
    const { refused, live } = await done
    await wait(latency)
    if (refused) throw new Error('refused')
    return { accepted: true, ...(answers && ['focus', 'click', 'selection'].includes(step.kind) ? { mirror_focused: live } : {}) }
  }) as never)
  renderer.doc = doc; renderer.sequence = 5; renderer.documentId = 'd'; renderer.kernelFocus = 'n2'
  Object.defineProperty(renderer.navigation, 'painted', { value: true, configurable: true })
  Object.defineProperty(renderer.navigation, 'present', { value: () => {}, configurable: true })
  const know = (id: string, node: Node, record: object) => { renderer.dom.set(id, node); renderer.ids.set(node, id); renderer.records.set(id, { id, ...record }) }
  know('n1', doc, { parent: null, kind: 'document' })
  for (const id of ['n2', 'n3', 'n4', 'n5']) { const el = doc.getElementById(id)!; know(id, el, { parent: 'n1', kind: 'element', tag: el.localName }) }
  know('n6', doc.getElementById('n5')!.firstChild!, { parent: 'n5', kind: 'text' })
  for (const id of ['n2', 'n3', 'n4']) (doc.getElementById(id) as HTMLInputElement).value = kernel.text[id]!
  renderer.bind(doc)
  renderer.applying = true; doc.getElementById('n2')!.focus(); renderer.applying = false; renderer.focusSent = 'n2'
  const caretAt = (caret?: number) => caret === undefined ? null : { anchor_id: 'n6', anchor_offset: caret, focus_id: 'n6', focus_offset: caret }
  try {
    await run({
      kernel, renderer,
      el: id => doc.getElementById(id) as HTMLInputElement,
      active: () => doc.activeElement?.id || 'none',
      type: text => { doc.activeElement!.dispatchEvent(new dom.window.InputEvent('beforeinput', { data: text, inputType: 'insertText', bubbles: true, cancelable: true })) },
      packet: (sequence, focused, caret) => ({ wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd', sequence, base_sequence: sequence - 1, reset: false, ops: [], scroll: [0, 0], focused, selection: caretAt(caret), resources: [], tiles: [], css_width: 390, css_height: 684, device_scale_factor: 1 }),
    })
  } finally {
    renderer.close()
    dom.window.close()
  }
}

for (const answers of [false, true]) {
  const kernelIs = answers ? 'the kernel names the focus' : 'a kernel before mirror_focused'
  test(`two fields quickly, then letters: they land in the second field (${kernelIs})`, async () => {
    await bench(answers, async ({ kernel, el, active, type }) => {
      el('n3').focus(); await wait(20); el('n4').focus(); await wait(160)
      assert.equal(active(), 'n4', 'the answer to the first field does not take the cursor back')
      for (const letter of 'xyz') { type(letter); await wait(20) }
      await wait(200)
      assert.deepEqual(kernel.text, { n2: 'mail', n3: 'anna', n4: 'bertaxyz', n5: '' })
    })
  })
}

test('two fields quickly, a packet of the first arrives before the answer to the second: the cursor stays', async () => {
  await bench(true, async ({ kernel, renderer, el, active, type, packet }) => {
    el('n3').focus(); await wait(20); el('n4').focus(); await wait(15)
    await renderer.apply(packet(6, 'n3')); await wait(120)
    assert.equal(active(), 'n4')
    type('x'); await wait(200)
    await renderer.apply(packet(7, 'n4')); await wait(5)
    assert.equal(active(), 'n4')
    assert.deepEqual(kernel.text, { n2: 'mail', n3: 'anna', n4: 'bertax', n5: '' })
  })
})

test('two fields quickly, the page keeps the first: the cursor goes there with the second answer', async () => {
  await bench(true, async ({ kernel, el, active }) => {
    kernel.react = step => { if (step.node_id === 'n4') kernel.live = 'n3' }
    el('n3').focus(); await wait(20); el('n4').focus(); await wait(160)
    assert.equal(active(), 'n3')
  })
})

test('two fields quickly, the second step fails: the cursor does not stay in a field the kernel never took', async () => {
  await bench(true, async ({ kernel, renderer, el, active, packet }) => {
    kernel.refuse = step => step.node_id === 'n4'
    el('n3').focus(); await wait(20); el('n4').focus(); await wait(100)
    await renderer.apply(packet(6, 'n3')); await wait(400)
    assert.equal(active(), 'n3')
  })
})

test('a late packet of the editor the person just left, with a moved caret, does not take the cursor back', async () => {
  await bench(true, async ({ kernel, renderer, el, active, type, packet }) => {
    renderer.applying = true; el('n5').focus(); renderer.applying = false
    kernel.live = 'n5'; renderer.kernelFocus = 'n5'; renderer.focusSent = 'n5'
    await renderer.apply(packet(6, 'n5', 3)); await wait(5)
    el('n3').focus(); await wait(90)
    await renderer.apply(packet(7, 'n5', 4))
    assert.equal(active(), 'n3')
    type('x'); await wait(200)
    await renderer.apply(packet(8, 'n3')); await wait(20)
    assert.equal(active(), 'n3')
    assert.deepEqual(kernel.text, { n2: 'mail', n3: 'annax', n4: 'berta', n5: '' })
  })
})

test('the page gives the focus back without a packet: at once with an answer, after about 200 ms without one', async () => {
  for (const [answers, least, most] of [[true, 0, 180], [false, 200, 700]] as const) {
    await bench(answers, async ({ kernel, el, active }) => {
      kernel.react = step => { if (step.node_id === 'n3') kernel.live = 'n2' }
      const start = performance.now()
      el('n3').focus()
      while (active() !== 'n2' && performance.now() - start < 2500) await wait(5)
      const took = performance.now() - start
      assert.ok(took >= least && took < most, `answers ${answers}: back after ${Math.round(took)} ms`)
    })
  }
})

test('nothing has the focus (null) is an answer: the cursor leaves the field at once', async () => {
  await bench(true, async ({ kernel, el, active }) => {
    kernel.react = step => { if (step.node_id === 'n3') kernel.live = null }
    el('n3').focus(); await wait(140)
    assert.equal(active(), 'none')
  })
})

test('a packet that names the chosen field before the answer comes is still taken, and nothing travels twice', async () => {
  await bench(true, async ({ kernel, renderer, el, active, type, packet }) => {
    const taken: unknown[] = [], steps: string[] = [], take = renderer.takeFocus.bind(renderer)
    renderer.takeFocus = (id: string | null) => { taken.push(id); take(id) }
    kernel.react = step => { steps.push(step.kind) }
    el('n3').focus(); await wait(20)
    await renderer.apply(packet(6, 'n3')); await wait(100)
    assert.deepEqual(taken, ['n3'])
    assert.equal(active(), 'n3')
    type('x'); await wait(200)
    assert.equal(kernel.text.n3, 'annax')
    assert.equal(steps[0], 'focus')
  })
})

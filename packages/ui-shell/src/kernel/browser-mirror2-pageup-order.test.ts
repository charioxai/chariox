// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { BrowserMirror2Renderer } from './browser-mirror2.js'

type RendererHarness = {
  bind(doc: unknown): void
  doc: unknown
  documentId: string
  navigation: { painted: boolean }
  ids: Map<unknown, string>
  records: Map<string, { kind: string }>
  localEcho: { id: string; superseded?: boolean; pending: number } | null
}

function makeRenderer(send: ConstructorParameters<typeof BrowserMirror2Renderer>[1]) {
  const iframe = { setAttribute: () => {}, addEventListener: () => {}, removeEventListener: () => {}, style: {} }
  const container = {
    ownerDocument: {
      createElement: () => iframe,
      addEventListener: () => {},
      removeEventListener: () => {},
      defaultView: { addEventListener: () => {}, removeEventListener: () => {} },
    },
    append: () => {},
    dispatchEvent: () => true,
  }
  const renderer = new BrowserMirror2Renderer(container as unknown as HTMLElement, send)
  const harness = renderer as unknown as RendererHarness
  harness.navigation.painted = true
  harness.documentId = 'doc-1'
  return { renderer, harness, iframe }
}

test('row 1755: Shift+PageUp inside a text input stays in key-queue order behind unconfirmed typed letters and supersedes local echo', async () => {
  const sent: Array<{ kind: string; key?: string }> = []
  let releaseSend!: () => void
  const gate = new Promise<void>(resolve => { releaseSend = resolve })
  const { harness, iframe } = makeRenderer(async action => {
    sent.push(action as { kind: string; key?: string })
    await gate
  })

  const input = {
    nodeType: 1,
    isConnected: true,
    localName: 'input',
    type: 'text',
    value: '',
    maxLength: -1,
    selectionStart: 0,
    selectionEnd: 0,
    dir: 'ltr',
    isContentEditable: false,
    closest: () => null,
    setSelectionRange(start: number, end: number) { this.selectionStart = start; this.selectionEnd = end },
    ownerDocument: { defaultView: { getComputedStyle: () => ({ direction: 'ltr' }) } },
  }
  harness.ids.set(input, 'n-input')
  harness.records.set('n-input', { kind: 'element' })

  const handlers = new Map<string, (event: unknown) => void>()
  const doc = {
    nodeType: 9,
    activeElement: input,
    defaultView: { frameElement: iframe, scrollX: 0, scrollY: 0 },
    addEventListener: (type: string, fn: (event: unknown) => void) => handlers.set(type, fn),
    removeEventListener: () => {},
    getSelection: () => null,
  }
  harness.doc = doc
  harness.bind(doc)

  const press = (key: string, shiftKey = false) => {
    let prevented = false
    handlers.get('keydown')!({
      key,
      shiftKey,
      ctrlKey: false,
      metaKey: false,
      altKey: false,
      isComposing: false,
      keyCode: 0,
      preventDefault: () => { prevented = true },
    })
    return prevented
  }

  // Type four letters fast while the kernel has not yet confirmed them, then Shift+PageUp and replacement letter.
  for (const ch of ['a', 'b', 'c', 'd']) assert.equal(press(ch), true)
  assert.equal(input.value, 'abcd')
  assert.equal(press('PageUp', true), true, 'Shift+PageUp inside an input must be intercepted and queued')
  assert.equal(harness.localEcho?.superseded, true, 'Shift+PageUp must supersede in-flight local echo')
  assert.equal(press('e'), true)

  releaseSend()
  await new Promise(resolve => setTimeout(resolve, 20))
  assert.equal(sent.some(action => action.kind === 'selection'), false, 'Shift+PageUp must not send a stale viewer selection/range sync')
  assert.deepEqual(
    sent.filter(action => action.kind === 'key').map(action => action.key),
    ['a', 'b', 'c', 'd', 'Shift+PageUp', 'e'],
  )
})

test('row 1755: Shift+PageUp works on email and number inputs where selectionStart is null, while checkbox keeps native scroll', async () => {
  for (const type of ['email', 'number'] as const) {
    const sent: Array<{ kind: string; key?: string }> = []
    const { harness, iframe } = makeRenderer(async action => { sent.push(action as { kind: string; key?: string }) })
    const input = {
      nodeType: 1,
      isConnected: true,
      localName: 'input',
      type,
      value: '1234',
      selectionStart: null,
      selectionEnd: null,
      disabled: false,
      readOnly: false,
      isContentEditable: false,
      closest: () => null,
    }
    harness.ids.set(input, `n-${type}`)
    harness.records.set(`n-${type}`, { kind: 'element' })
    const handlers = new Map<string, (event: unknown) => void>()
    const doc = {
      nodeType: 9,
      activeElement: input,
      defaultView: { frameElement: iframe, scrollX: 0, scrollY: 0 },
      addEventListener: (ev: string, fn: (event: unknown) => void) => handlers.set(ev, fn),
      removeEventListener: () => {},
      getSelection: () => null,
    }
    harness.doc = doc
    harness.bind(doc)
    let prevented = false
    handlers.get('keydown')!({
      key: 'PageUp',
      shiftKey: true,
      ctrlKey: false,
      metaKey: false,
      altKey: false,
      isComposing: false,
      keyCode: 0,
      preventDefault: () => { prevented = true },
    })
    assert.equal(prevented, true, `Shift+PageUp must be queued for <input type="${type}">`)
    await new Promise(resolve => setTimeout(resolve, 10))
    assert.deepEqual(sent.map(a => a.key), ['Shift+PageUp'])
  }

  // Non-text input (checkbox) must keep native PageDown/PageUp scroll.
  const sent: unknown[] = []
  const { harness, iframe } = makeRenderer(async action => { sent.push(action) })
  const checkbox = {
    nodeType: 1,
    isConnected: true,
    localName: 'input',
    type: 'checkbox',
    disabled: false,
    readOnly: false,
    isContentEditable: false,
    closest: () => null,
  }
  const handlers = new Map<string, (event: unknown) => void>()
  const doc = {
    nodeType: 9,
    activeElement: checkbox,
    defaultView: { frameElement: iframe, scrollX: 0, scrollY: 0 },
    addEventListener: (ev: string, fn: (event: unknown) => void) => handlers.set(ev, fn),
    removeEventListener: () => {},
    getSelection: () => null,
  }
  harness.doc = doc
  harness.bind(doc)
  let prevented = false
  handlers.get('keydown')!({
    key: 'PageDown',
    shiftKey: false,
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    isComposing: false,
    keyCode: 0,
    preventDefault: () => { prevented = true },
  })
  assert.equal(prevented, false, 'checkbox must keep native PageDown scrolling')
  assert.deepEqual(sent, [])
})

test('row 1755: PageUp and PageDown outside editable fields still scroll the viewer natively', () => {
  const sent: unknown[] = []
  const { harness, iframe } = makeRenderer(async action => { sent.push(action) })
  const body = { nodeType: 1, localName: 'body', isContentEditable: false, closest: () => null }
  const handlers = new Map<string, (event: unknown) => void>()
  const bodyDoc = {
    nodeType: 9,
    activeElement: body,
    defaultView: { frameElement: iframe, scrollX: 0, scrollY: 0 },
    addEventListener: (type: string, fn: (event: unknown) => void) => handlers.set(type, fn),
    removeEventListener: () => {},
    getSelection: () => null,
  }
  harness.doc = bodyDoc
  harness.bind(bodyDoc)
  const press = (key: string, shiftKey = false) => {
    let prevented = false
    handlers.get('keydown')!({
      key,
      shiftKey,
      ctrlKey: false,
      metaKey: false,
      altKey: false,
      isComposing: false,
      keyCode: 0,
      preventDefault: () => { prevented = true },
    })
    return prevented
  }
  assert.equal(press('PageDown'), false)
  assert.equal(press('PageUp'), false)
  assert.deepEqual(sent, [])
})

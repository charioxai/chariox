import test from 'node:test'
import assert from 'node:assert/strict'
import { attachBrowserMirror, browserMirrorMinimumProtocolVersion, BrowserMirrorRenderer } from './browser-mirror.js'

test('MP-08/MP-10: non-finite wheel deltas do not poison fractional accumulator', async () => {
  const actions: Array<{ delta_x?: number; delta_y?: number }> = []
  const node = {} as Node
  const listeners = new Map<string, EventListener>()
  const doc = {
    defaultView: { innerHeight: Number.POSITIVE_INFINITY, getComputedStyle: () => ({ lineHeight: 'Infinity' }) },
    addEventListener(kind: string, fn: EventListener) { listeners.set(kind, fn) },
    removeEventListener() {},
  }
  const renderer = Object.create(BrowserMirrorRenderer.prototype) as any
  Object.assign(renderer, {
    documentBindings: new Map(), disposed: false, applying: false, sequence: 1, documentId: 'd',
    inputChain: Promise.resolve(), pendingInputs: 0, localFocus: null, nativeFocus: null,
    ids: new WeakMap([[node, 'n1']]),
    records: new Map([['n1', { id: 'n1', kind: 'element' }]]),
    input: async (action: unknown) => { actions.push(action as { delta_x?: number; delta_y?: number }) },
    failure: (error: unknown) => { throw error },
  })
  renderer.bindEvents(doc)
  const wheel = (deltaX: number, deltaY: number, deltaMode = 0) => {
    const event = new Event('wheel')
    Object.assign(event, { deltaX, deltaY, deltaMode })
    Object.defineProperty(event, 'composedPath', { value: () => [node] })
    listeners.get('wheel')!(event)
  }
  wheel(Number.NaN, 10)
  wheel(0, Number.POSITIVE_INFINITY)
  wheel(0, 5)
  wheel(0, 1, 1)
  wheel(0, 1, 2)
  await renderer.inputChain
  assert.deepEqual(actions.map((a) => a.delta_y), [5, 16, 800])
})

test('MP-08/MP-11: masked nodes refuse beforeinput, composition, and selection actions and empty compositionend is ignored', async () => {
  const actions: unknown[] = []
  const maskedNode = {} as Node
  const normalNode = {} as Node
  const listeners = new Map<string, EventListener>()
  let selection: { isCollapsed: boolean; anchorNode: Node; anchorOffset: number; focusNode: Node; focusOffset: number } | null = null
  const doc = {
    getSelection: () => selection,
    addEventListener(kind: string, fn: EventListener) { listeners.set(kind, fn) },
    removeEventListener() {},
  }
  const renderer = Object.create(BrowserMirrorRenderer.prototype) as any
  Object.assign(renderer, {
    documentBindings: new Map(), disposed: false, applying: false, sequence: 1, documentId: 'd',
    inputChain: Promise.resolve(), pendingInputs: 0, localFocus: null, nativeFocus: null,
    ids: new WeakMap([[maskedNode, 'm1'], [normalNode, 'n1']]),
    records: new Map([['m1', { id: 'm1', kind: 'mask' }], ['n1', { id: 'n1', kind: 'element' }]]),
    input: async (action: unknown) => { actions.push(action) },
    failure: (error: unknown) => { throw error },
  })
  renderer.bindEvents(doc)
  const emit = (kind: string, target: Node, extra: Record<string, unknown> = {}) => {
    const event = new Event(kind, { cancelable: true })
    Object.assign(event, extra)
    Object.defineProperty(event, 'composedPath', { value: () => [target] })
    listeners.get(kind)!(event)
  }

  emit('beforeinput', maskedNode, { inputType: 'insertText', data: 'secret', isComposing: false })
  emit('compositionupdate', maskedNode, { data: 'a' })
  emit('compositionend', maskedNode, { data: 'a' })
  selection = { isCollapsed: false, anchorNode: maskedNode, anchorOffset: 0, focusNode: normalNode, focusOffset: 1 }
  listeners.get('selectionchange')!(new Event('selectionchange'))
  emit('compositionend', normalNode, { data: '' })
  emit('compositionend', normalNode, { data: 'ok' })
  selection = { isCollapsed: false, anchorNode: normalNode, anchorOffset: 0, focusNode: normalNode, focusOffset: 2 }
  listeners.get('selectionchange')!(new Event('selectionchange'))
  await renderer.inputChain

  assert.deepEqual(actions, [
    { kind: 'text', node_id: 'n1', text: 'ok' },
    { kind: 'selection', anchor_id: 'n1', anchor_offset: 0, focus_id: 'n1', focus_offset: 2 },
  ])
})

test('MP-08/MP-11: attachBrowserMirror validates binding fields and subscription_id', async () => {
  const badBindings = [
    { tab_id: '', generation: 1, device_scale_factor: 1 },
    { tab_id: 't', generation: -1, device_scale_factor: 1 },
    { tab_id: 't', generation: Number.NaN, device_scale_factor: 1 },
    { tab_id: 't', generation: 1, device_scale_factor: 3 },
  ]
  for (const binding of badBindings) {
    await assert.rejects(
      attachBrowserMirror(
        { protocolVersion: browserMirrorMinimumProtocolVersion, request: async () => assert.fail('must not request') },
        {} as HTMLElement,
        binding as any,
        () => {},
      ),
      /invalid mirror binding/,
    )
  }
  await assert.rejects(
    attachBrowserMirror(
      { protocolVersion: browserMirrorMinimumProtocolVersion, request: async () => ({ KernelBrowser: { result: { subscription_id: '' } } }) },
      {} as HTMLElement,
      { tab_id: 't', generation: 1, device_scale_factor: 1 },
      () => {},
    ),
    /invalid mirror subscription/,
  )
})

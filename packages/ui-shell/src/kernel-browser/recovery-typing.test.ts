import assert from 'node:assert/strict'
import test from 'node:test'
import { JSDOM } from 'jsdom'
import { captureRecoveryTyping, holdRecoveryClick } from './recovery-typing.js'
import type { FocusAction, NodeLocator, Pin, TypingAction } from '../kernel/mirror-typing-hold.js'

test('captureRecoveryTyping pierces Shadow DOM and padded child iframes and restores deep Shadow DOM focus', () => {
  const dom = new JSDOM('<!doctype html><html><body><div id="wrap"><div id="container"><iframe id="mirror"></iframe></div></div></body></html>')
  const doc = dom.window.document
  const container = doc.getElementById('container')!
  const frame = doc.getElementById('mirror') as HTMLIFrameElement

  const pageDom = new JSDOM('<!doctype html><html><body><x-box id="host"></x-box><iframe id="child"></iframe></body></html>')
  const pageDoc = pageDom.window.document
  const host = pageDoc.getElementById('host')!
  const shadow = host.attachShadow({ mode: 'open' })
  const innerInput = pageDoc.createElement('input')
  innerInput.id = 'inner-input'
  shadow.appendChild(innerInput)

  const childFrame = pageDoc.getElementById('child') as HTMLIFrameElement
  const childDom = new JSDOM('<!doctype html><html><body><input id="child-input"></body></html>')
  const childDoc = childDom.window.document
  const childInput = childDoc.getElementById('child-input')!

  Object.defineProperty(frame, 'contentDocument', { value: pageDoc })
  Object.defineProperty(frame, 'contentWindow', { value: pageDom.window })
  Object.defineProperty(frame, 'offsetWidth', { value: 500 })
  Object.defineProperty(frame, 'offsetHeight', { value: 400 })
  frame.getBoundingClientRect = () => ({ left: 0, top: 0, x: 0, y: 0, width: 500, height: 400, right: 500, bottom: 400, toJSON() {} })
  innerInput.getBoundingClientRect = () => ({ left: 30, top: 30, x: 30, y: 30, width: 160, height: 30, right: 190, bottom: 60, toJSON() {} })

  Object.defineProperty(childFrame, 'contentDocument', { value: childDoc })
  Object.defineProperty(childDom.window, 'frameElement', { value: childFrame })
  Object.defineProperty(childFrame, 'offsetWidth', { value: 256 })
  Object.defineProperty(childFrame, 'offsetHeight', { value: 116 })
  childFrame.style.border = '6px solid'
  childFrame.style.padding = '12px 0 0 12px'
  Object.defineProperty(childDom.window, 'innerWidth', { value: 256 - 2 * 6 - 12 })
  Object.defineProperty(childDom.window, 'innerHeight', { value: 116 - 2 * 6 - 12 })
  childFrame.getBoundingClientRect = () => ({ left: 20, top: 120, x: 20, y: 120, width: 256, height: 116, right: 276, bottom: 236, toJSON() {} })
  childInput.getBoundingClientRect = () => ({ left: 15, top: 10, x: 15, y: 10, width: 150, height: 30, right: 165, bottom: 40, toJSON() {} })

  pageDoc.elementFromPoint = (x, y) => (y < 100 ? host : childFrame)
  ;(shadow as ShadowRoot & { elementFromPoint: (x: number, y: number) => Element | null }).elementFromPoint = () => innerInput
  let childHitPoint: [number, number] | null = null
  childDoc.elementFromPoint = (x, y) => {
    childHitPoint = [x, y]
    return childInput
  }

  // Simulate deep Shadow DOM focus before capture starts.
  Object.defineProperty(doc, 'activeElement', { get: () => activeDocEl, configurable: true })
  let activeDocEl: Element | null = frame
  Object.defineProperty(pageDoc, 'activeElement', { value: host, configurable: true })
  Object.defineProperty(shadow, 'activeElement', { value: innerInput, configurable: true })
  let innerFocused = false
  innerInput.focus = () => { innerFocused = true }

  const held: Array<{ action: TypingAction | FocusAction; pin?: Pin }> = []
  const stop = captureRecoveryTyping(frame, container, (action, pin) => held.push({ action, pin }))
  const sink = doc.querySelector('textarea[data-browser-recovery-typing]') as HTMLTextAreaElement
  assert.ok(sink)
  activeDocEl = sink

  container.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, cancelable: true, button: 0, clientX: 50, clientY: 45 }))
  container.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, cancelable: true, button: 0, clientX: 73, clientY: 163 }))

  assert.equal(held.length, 2)
  const describeLoc = (loc: NodeLocator) => `${loc.scope ?? 'doc'}:${loc.id ?? loc.name}`
  assert.deepEqual(held[0]!.pin!(describeLoc), { kind: 'click', node_id: 'shadow:inner-input', x: 20, y: 15 })
  assert.deepEqual(childHitPoint, [35, 25])
  assert.deepEqual(held[1]!.pin!(describeLoc), { kind: 'click', node_id: 'frame:child-input', x: 20, y: 15 })

  // Window-point recovery click also resolves slotted interactive Shadow DOM ancestors.
  const slotHost = pageDoc.createElement('ui-btn')
  const slotShadow = slotHost.attachShadow({ mode: 'open' })
  const shadowBtn = pageDoc.createElement('button')
  shadowBtn.id = 'slotted-btn'
  const slot = pageDoc.createElement('slot')
  shadowBtn.appendChild(slot)
  slotShadow.appendChild(shadowBtn)
  const label = pageDoc.createElement('span')
  slotHost.appendChild(label)
  pageDoc.body.appendChild(slotHost)
  Object.defineProperty(label, 'assignedSlot', { value: slot, configurable: true })
  shadowBtn.getBoundingClientRect = () => ({ left: 10, top: 250, x: 10, y: 250, width: 100, height: 30, right: 110, bottom: 280, toJSON() {} })
  pageDoc.elementFromPoint = () => label

  const winClick = new dom.window.MouseEvent('click', { bubbles: true, cancelable: true, button: 0, clientX: 40, clientY: 265 })
  assert.equal(holdRecoveryClick(doc.body, winClick), true)
  assert.deepEqual(held[2]!.pin!(describeLoc, frame), { kind: 'click', node_id: 'shadow:slotted-btn', x: 30, y: 15 })

  stop(frame)
  assert.equal(innerFocused, true, 'ending capture on same frame must restore focus to deep Shadow DOM activeElement')
})

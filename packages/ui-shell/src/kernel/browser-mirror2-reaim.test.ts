// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { JSDOM } from 'jsdom'
import { aimOf, reaim } from './browser-mirror2-reaim.js'

function mockShadowButton(doc: Document, label: string): { host: HTMLElement; button: HTMLButtonElement } {
  const host = doc.createElement('ui-btn')
  host.textContent = label
  const shadow = host.attachShadow({ mode: 'open' })
  const style = doc.createElement('style')
  style.textContent = 'button { padding: 8px; }'
  const button = doc.createElement('button')
  const slot = doc.createElement('slot')
  button.appendChild(slot)
  shadow.append(style, button)
  Object.defineProperty(slot, 'assignedNodes', {
    value: () => [...host.childNodes],
  })
  return { host, button }
}

test('reaim resolves sibling shadow hosts by composed text and refuses ambiguous identical twins', () => {
  const dom = new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>')
  const doc = dom.window.document
  const root = doc.getElementById('root')!

  const save = mockShadowButton(doc, 'Save')
  const cancel = mockShadowButton(doc, 'Cancel')
  root.append(save.host, cancel.host)

  const aim = aimOf(save.button, [10, 10], doc)
  assert.equal(aim.text, 'Save')
  assert.equal(aim.scopes[0]?.host.text, 'Save')

  root.replaceChildren()
  const save2 = mockShadowButton(doc, 'Save')
  const cancel2 = mockShadowButton(doc, 'Cancel')
  root.append(save2.host, cancel2.host)

  const aimed = reaim(doc, aim, true)
  assert.equal(typeof aimed, 'object')
  assert.ok((aimed as { element: Element }).element === save2.button)

  // Identical sibling hosts with the same composed text remain ambiguous and refuse.
  const saveDup = mockShadowButton(doc, 'Save')
  root.append(saveDup.host)
  assert.equal(reaim(doc, aim, true), 'gone')
})

test('reaim refuses swapped slotted button labels at the same coordinates', () => {
  const dom = new JSDOM('<!doctype html><html><body><div id="panel"></div></body></html>')
  const doc = dom.window.document
  const panel = doc.getElementById('panel')!
  const shadow = panel.attachShadow({ mode: 'open' })
  const btn = doc.createElement('button')
  const slot = doc.createElement('slot')
  btn.appendChild(slot)
  shadow.appendChild(btn)

  const label = doc.createElement('span')
  label.textContent = 'Buy'
  panel.appendChild(label)
  Object.defineProperty(label, 'assignedSlot', { value: slot, configurable: true })
  Object.defineProperty(slot, 'assignedNodes', { value: () => [label], configurable: true })

  const aim = aimOf(label, [20, 20], doc)
  assert.equal(aim.anchor?.text, 'Buy')

  label.textContent = 'Delete'
  const extra = doc.createElement('span')
  extra.textContent = 'Delete'
  doc.body.appendChild(extra)
  doc.elementFromPoint = () => label

  assert.equal(reaim(doc, aim, true), 'text')
})

test('reaim accounts for iframe padding and separate X/Y scale in scopeAndCoords and hitAtPoint', () => {
  const dom = new JSDOM('<!doctype html><html><body><iframe id="f"></iframe></body></html>')
  const doc = dom.window.document
  const iframe = doc.getElementById('f') as HTMLIFrameElement
  const innerDom = new JSDOM('<!doctype html><html><body><a><span>Open</span></a><a><span>Open</span></a></body></html>')
  const innerDoc = innerDom.window.document
  const spans = innerDoc.querySelectorAll('a span')
  const target = spans[1]!

  Object.defineProperty(iframe, 'contentDocument', { value: innerDoc })
  Object.defineProperty(innerDoc.defaultView!, 'frameElement', { value: iframe })
  Object.defineProperty(iframe, 'offsetWidth', { value: 216 })
  Object.defineProperty(iframe, 'offsetHeight', { value: 236 })
  Object.defineProperty(iframe, 'clientLeft', { value: 8 })
  Object.defineProperty(iframe, 'clientTop', { value: 8 })
  iframe.style.paddingLeft = '20px'
  iframe.style.paddingTop = '40px'
  iframe.getBoundingClientRect = () => ({ left: 40, top: 260, x: 40, y: 260, width: 432, height: 118, right: 472, bottom: 378, toJSON() {} })
  target.getBoundingClientRect = () => ({ left: 0, top: 90, x: 0, y: 90, width: 100, height: 30, right: 100, bottom: 120, toJSON() {} })

  const aim = aimOf(target, [10, 100], doc)
  // x: 40 + (10 + 8 + 20) * 2 = 116; y: 260 + (100 + 8 + 40) * 0.5 = 334
  assert.deepEqual(aim.at, [116, 334])

  let innerPoint: [number, number] | null = null
  doc.elementFromPoint = (x, y) => (x >= 40 && x <= 472 && y >= 260 && y <= 378 ? iframe : doc.body)
  innerDoc.elementFromPoint = (x, y) => {
    innerPoint = [x, y]
    return target
  }

  const aimed = reaim(doc, aim, true)
  assert.deepEqual(innerPoint, [10, 100])
  assert.equal(typeof aimed, 'object')
  assert.ok((aimed as { element: Element }).element === target)
  assert.equal((aimed as { x?: number }).x, 10)
  assert.equal((aimed as { y?: number }).y, 10)
})

// Two cards that look alike to the attributes: the one clicked is gone when the click arrives.
for (const [names, likeness] of [[['Alice', 'Bob'], 'only the text'], [['Card', 'Card'], 'nothing']] as const) test(`reaim never moves a click to the card left over when ${likeness} told the two apart`, () => {
  const dom = new JSDOM('<!doctype html><body></body>'), doc = dom.window.document
  const card = (name: string): { host: HTMLElement; link: HTMLElement } => {
    const host = doc.createElement('ui-card'), shadow = host.attachShadow({ mode: 'open' })
    shadow.innerHTML = `<p>${name}</p><a role="link">Follow</a>`
    return { host, link: shadow.querySelector('a')! }
  }
  const [first, second] = [card(names[0]), card(names[1])]
  doc.body.append(first.host, second.host)
  const aim = aimOf(first.link, [10, 10], doc)
  doc.elementFromPoint = () => second.host
  if (names[0] !== names[1]) assert.ok((reaim(doc, aim, false) as { element: Element }).element === first.link, 'both there: the text tells them apart')
  first.link.remove()
  assert.equal(typeof reaim(doc, aim, true), 'string', 'the link is gone from its card')
  first.host.remove()
  assert.equal(reaim(doc, aim, true), 'gone', 'the card is gone')
  dom.window.close()
})

test('Row 1840: uniqueOnly requires uniqueness in both source and target docs and tolerates mirror visited href changes', () => {
  // Mirror links always carry href="#" (unvisited) or href="" (visited).
  const domTwo = new JSDOM('<!doctype html><body><a href="#">hide</a><a href="#">hide</a></body>')
  const dup0 = domTwo.window.document.querySelectorAll('a')[0]!
  dup0.getBoundingClientRect = () => ({ left: 10, top: 10, x: 10, y: 10, width: 60, height: 20, right: 70, bottom: 30, toJSON() {} })
  const dupAim = aimOf(dup0, [20, 20], domTwo.window.document)
  domTwo.window.document.elementFromPoint = () => dup0

  // Repeated links in both source and new doc -> ambiguous under uniqueOnly.
  assert.equal(reaim(domTwo.window.document, dupAim, true, true), 'ambiguous')

  // Two rows -> one row left after reload: target was not unique when clicked -> still ambiguous under uniqueOnly.
  const domOneLeft = new JSDOM('<!doctype html><body><a href="#">hide</a></body>')
  const leftLink = domOneLeft.window.document.querySelector('a')!
  leftLink.getBoundingClientRect = () => ({ left: 10, top: 10, x: 10, y: 10, width: 60, height: 20, right: 70, bottom: 30, toJSON() {} })
  domOneLeft.window.document.elementFromPoint = () => leftLink
  assert.equal(reaim(domOneLeft.window.document, dupAim, true, true), 'ambiguous')

  // Unique mirror link whose visited state changed ("#" -> "") still matches in both same-doc and uniqueOnly retries.
  const domUnvisited = new JSDOM('<!doctype html><body><a href="#">Read story</a><a href="#">Other</a></body>')
  const story = domUnvisited.window.document.querySelectorAll('a')[0]!
  story.getBoundingClientRect = () => ({ left: 10, top: 10, x: 10, y: 10, width: 90, height: 20, right: 100, bottom: 30, toJSON() {} })
  const storyAim = aimOf(story, [20, 20], domUnvisited.window.document)
  const domVisited = new JSDOM('<!doctype html><body><a href="">Read story</a><a href="#">Other</a></body>')
  const visitedStory = domVisited.window.document.querySelectorAll('a')[0]!
  assert.ok((reaim(domVisited.window.document, storyAim, true, false) as { element: Element }).element === visitedStory)
  assert.ok((reaim(domVisited.window.document, storyAim, true, true) as { element: Element }).element === visitedStory)

  // Unique in source but duplicated in new doc -> ambiguous under uniqueOnly.
  const domNowDup = new JSDOM('<!doctype html><body><a href="#">Read story</a><a href="#">Read story</a></body>')
  assert.equal(reaim(domNowDup.window.document, storyAim, true, true), 'ambiguous')

  domTwo.window.close()
  domOneLeft.window.close()
  domUnvisited.window.close()
  domVisited.window.close()
  domNowDup.window.close()
})

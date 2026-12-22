import assert from 'node:assert/strict'
import test from 'node:test'
import { JSDOM } from 'jsdom'
import { findNode, locateNode } from './mirror-locator.js'

test('mirror-locator falls back to structural path/signature for duplicate ids and refuses post-resync id collisions', () => {
  const dom = new JSDOM(
    '<!doctype html><html><body><div class="mobile"><input id="q" name="mobile"></div><div class="desktop"><input id="q" name="desktop"></div></body></html>',
  )
  const doc = dom.window.document
  const inputs = doc.querySelectorAll('input')

  const loc = locateNode(doc, inputs[1]!)
  assert.ok(loc)
  assert.equal(loc.id, undefined, 'duplicate id must not be used as sole identity')
  assert.equal(findNode(doc, loc), inputs[1])

  // Unique id at locate time becomes duplicated after resync: must refuse instead of targeting the first duplicate.
  doc.body.innerHTML = '<div><input id="email" name="primary"></div>'
  const orig = doc.getElementById('email')!
  const uniqueLoc = locateNode(doc, orig)
  assert.ok(uniqueLoc)
  assert.equal(uniqueLoc.id, 'email')

  doc.body.innerHTML = '<div><input id="email" name="modal-dup"></div><div><input id="email" name="primary"></div>'
  assert.equal(findNode(doc, uniqueLoc), null)
})

test('mirror-locator handles special characters in unique ids and deeply nested shadow roots', () => {
  const dom = new JSDOM('<!doctype html><html><body><input id=\'a"b\\c\n1\' name="special"><div id="host-root"></div></body></html>')
  const doc = dom.window.document
  const special = doc.querySelector('input')!
  const specialLoc = locateNode(doc, special)
  assert.ok(specialLoc)
  assert.equal(specialLoc.id, 'a"b\\c\n1')
  assert.equal(findNode(doc, specialLoc), special)

  let cur: Document | ShadowRoot | Element = doc.getElementById('host-root')!
  for (let i = 0; i < 6; i++) {
    const host = doc.createElement(`x-l${i}`)
    cur.appendChild(host)
    cur = host.attachShadow({ mode: 'open' })
  }
  const deepInput = doc.createElement('input')
  deepInput.setAttribute('name', 'deep-field')
  cur.appendChild(deepInput)

  const deepLoc = locateNode(doc, deepInput)
  assert.ok(deepLoc)
  assert.equal(findNode(doc, deepLoc), deepInput)
})

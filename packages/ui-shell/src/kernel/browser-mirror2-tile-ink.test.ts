// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { isTileInk, paintTileInk } from './browser-mirror2-tile-ink.js'

function makeFakeStyle(initial: Record<string, [string, string]> = {}) {
  const props = new Map<string, [string, string]>(Object.entries(initial))
  return {
    getPropertyValue: (name: string) => props.get(name)?.[0] ?? '',
    getPropertyPriority: (name: string) => props.get(name)?.[1] ?? '',
    setProperty: (name: string, value: string, priority = '') => { props.set(name, [value, priority]) },
    removeProperty: (name: string) => { const prev = props.get(name)?.[0] ?? ''; props.delete(name); return prev },
  }
}

function makeFakeHost(initialStyle: Record<string, [string, string]>, computedPosition = 'static') {
  const children: Array<{ attrs: Set<string>; style: ReturnType<typeof makeFakeStyle>; hasAttribute: (n: string) => boolean; setAttribute: (n: string, v: string) => void; remove: () => void }> = []
  const style = makeFakeStyle(initialStyle)
  const doc = {
    defaultView: {
      getComputedStyle: () => ({
        position: style.getPropertyValue('position') || computedPosition,
        borderLeftWidth: '0px',
        borderTopWidth: '0px',
      }),
    },
    createElement: () => {
      const attrs = new Set<string>()
      const child = {
        attrs,
        style: makeFakeStyle(),
        hasAttribute: (n: string) => attrs.has(n),
        setAttribute: (n: string) => { attrs.add(n) },
        remove: () => { const i = children.indexOf(child); if (i >= 0) children.splice(i, 1) },
      }
      return child
    },
  }
  const el = {
    children,
    style,
    ownerDocument: doc,
    append: (child: (typeof children)[number]) => { children.push(child) },
  }
  return el as unknown as HTMLElement
}

test('paintTileInk restores prior overflow and position inline styles when cleared', () => {
  const host = makeFakeHost({ 'overflow-x': ['hidden', 'important'], 'overflow-y': ['scroll', ''] }, 'static')
  const box = { x: -10, y: 0, width: 120, height: 80 }

  paintTileInk(host, box, 'blob:first')
  assert.equal(Array.from(host.children).some(isTileInk), true)
  for (const overflow of ['overflow-x', 'overflow-y']) {
    assert.equal(host.style.getPropertyValue(overflow), 'visible')
    assert.equal(host.style.getPropertyPriority(overflow), 'important')
  }
  assert.equal(host.style.getPropertyValue('position'), 'relative')
  assert.equal(host.style.getPropertyPriority('position'), 'important')

  // Repainting while active must preserve the original saved inline styles rather than overwriting them with our own overrides.
  paintTileInk(host, box, 'blob:second')
  paintTileInk(host, box, null)
  assert.equal(Array.from(host.children).some(isTileInk), false)
  assert.equal(host.style.getPropertyValue('overflow-x'), 'hidden')
  assert.equal(host.style.getPropertyPriority('overflow-x'), 'important')
  assert.equal(host.style.getPropertyValue('overflow-y'), 'scroll')
  assert.equal(host.style.getPropertyPriority('overflow-y'), '')
  assert.equal(host.style.getPropertyValue('position'), '')
  assert.equal(host.style.getPropertyPriority('position'), '')
})

test('paintTileInk does not overwrite subsequent author style updates when cleared', () => {
  const host = makeFakeHost({ 'overflow-x': ['hidden', ''], 'overflow-y': ['hidden', ''] }, 'static')
  const box = { x: -10, y: 0, width: 120, height: 80 }

  paintTileInk(host, box, 'blob:first')
  // Page subsequently sets its own overflow/position style.
  host.style.setProperty('overflow-x', 'clip', '')
  host.style.setProperty('overflow-y', 'clip', '')
  host.style.setProperty('position', 'fixed', '')
  paintTileInk(host, box, null)
  assert.equal(host.style.getPropertyValue('overflow-x'), 'clip')
  assert.equal(host.style.getPropertyValue('overflow-y'), 'clip')
  assert.equal(host.style.getPropertyValue('position'), 'fixed')
})

test('Row 2545: paintTileInk keeps left/top at 0px and positions via transform translate', () => {
  const host = makeFakeHost({}, 'relative')
  paintTileInk(host, { x: 708, y: 642, width: 60, height: 184 }, 'blob:collapsed')
  const ink = Array.from(host.children).find(isTileInk) as unknown as { style: ReturnType<typeof makeFakeStyle> }
  assert.ok(ink)
  assert.equal(ink.style.getPropertyValue('left'), '0px')
  assert.equal(ink.style.getPropertyValue('top'), '0px')
  assert.equal(ink.style.getPropertyValue('transform'), 'translate(708px, 642px)')
  assert.equal(ink.style.getPropertyValue('width'), '60px')
  assert.equal(ink.style.getPropertyValue('height'), '184px')

  paintTileInk(host, { x: 504, y: 642, width: 264, height: 184 }, 'blob:expanded')
  assert.equal(ink.style.getPropertyValue('left'), '0px')
  assert.equal(ink.style.getPropertyValue('top'), '0px')
  assert.equal(ink.style.getPropertyValue('transform'), 'translate(504px, 642px)')
  assert.equal(ink.style.getPropertyValue('width'), '264px')
  assert.equal(ink.style.getPropertyValue('height'), '184px')
})

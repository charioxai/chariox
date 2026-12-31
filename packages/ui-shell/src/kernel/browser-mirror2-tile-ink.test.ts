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

function makeFakeHost(initialStyle: Record<string, [string, string]>, computedPosition = 'static', devicePixelRatio = 1) {
  const children: Array<{ attrs: Set<string>; style: ReturnType<typeof makeFakeStyle>; hasAttribute: (n: string) => boolean; setAttribute: (n: string, v: string) => void; remove: () => void }> = []
  const style = makeFakeStyle(initialStyle)
  const doc = {
    defaultView: {
      devicePixelRatio,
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

test('Row 2545: paintTileInk keeps translate on whole device pixels and puts sub-pixel remainder in left/top', () => {
  // Element at x = 312.5 -> kernel sends tile.x = -0.5; translate must stay whole device pixels so Chrome does not blur.
  const host1x = makeFakeHost({}, 'relative', 1)
  paintTileInk(host1x, { x: -0.5, y: 12.5, width: 48, height: 48 }, 'blob:half')
  const ink1x = Array.from(host1x.children).find(isTileInk) as unknown as { style: ReturnType<typeof makeFakeStyle> }
  assert.ok(ink1x)
  assert.equal(ink1x.style.getPropertyValue('left'), '-0.5px')
  assert.equal(ink1x.style.getPropertyValue('top'), '0.5px')
  assert.equal(ink1x.style.getPropertyValue('transform'), 'translate(0px, 12px)')

  // At 2x DPR, 0.5 CSS px is 1 whole device pixel; only the < 1 device-px remainder (0.25 CSS px) goes into left/top.
  const host2x = makeFakeHost({}, 'relative', 2)
  paintTileInk(host2x, { x: 10.75, y: -1.25, width: 48, height: 48 }, 'blob:dpr2')
  const ink2x = Array.from(host2x.children).find(isTileInk) as unknown as { style: ReturnType<typeof makeFakeStyle> }
  assert.ok(ink2x)
  assert.equal(ink2x.style.getPropertyValue('left'), '0.25px')
  assert.equal(ink2x.style.getPropertyValue('top'), '-0.25px')
  assert.equal(ink2x.style.getPropertyValue('transform'), 'translate(10.5px, -1px)')
})

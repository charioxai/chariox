// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'

import { forwardsDrag, pointerFocusTarget } from './browser-mirror2-drag.js'

type FakeEl = {
  id?: string
  tagName: string
  attrs: Record<string, string>
  parentElement: FakeEl | null
  assignedSlot: FakeEl | null
  root: { nodeType: number; host?: FakeEl }
  getAttribute: (name: string) => string | null
  hasAttribute: (name: string) => boolean
  getRootNode: () => { nodeType: number; host?: FakeEl }
  matches: (selector: string) => boolean
  closest: (selector: string) => FakeEl | null
}

function makeEl(tagName: string, attrs: Record<string, string> = {}, root: { nodeType: number; host?: FakeEl } = { nodeType: 9 }): FakeEl {
  const lower = tagName.toLowerCase()
  const el: FakeEl = {
    id: attrs.id,
    tagName: tagName.toUpperCase(),
    attrs,
    parentElement: null,
    assignedSlot: null,
    root,
    getAttribute: name => (Object.hasOwn(attrs, name) ? attrs[name]! : null),
    hasAttribute: name => Object.hasOwn(attrs, name),
    getRootNode: () => el.root,
    matches(selector) {
      if (selector.includes('button:not(:disabled)') && lower === 'button' && !Object.hasOwn(attrs, 'disabled')) return true
      if (selector.includes('[role="slider"]') && attrs.role === 'slider') return true
      if (selector === 'svg' && lower === 'svg') return true
      return false
    },
    closest: () => null,
  }
  return el
}

test('pointerFocusTarget walks assignedSlot into shadow DOM focusable buttons and inert wrappers', () => {
  const host = makeEl('my-btn')
  const shadowRoot = { nodeType: 11, host }
  const innerBtn = makeEl('button', { id: 'inner-btn' }, shadowRoot)
  const slot = makeEl('slot', {}, shadowRoot)
  slot.parentElement = innerBtn
  const label = makeEl('span', { id: 'lbl' })
  label.parentElement = host
  label.assignedSlot = slot

  assert.equal(pointerFocusTarget(label as unknown as Element), innerBtn as unknown as HTMLElement)

  // Inert wrapper around <slot> inside shadow DOM blocks pointer focus on slotted button.
  const modalHost = makeEl('my-modal')
  const modalShadow = { nodeType: 11, host: modalHost }
  const inertWrap = makeEl('div', { inert: '' }, modalShadow)
  const modalSlot = makeEl('slot', {}, modalShadow)
  modalSlot.parentElement = inertWrap
  const slottedBtn = makeEl('button', { id: 'sbtn' })
  slottedBtn.parentElement = modalHost
  slottedBtn.assignedSlot = modalSlot

  assert.equal(pointerFocusTarget(slottedBtn as unknown as Element), null)
})

test('forwardsDrag recognizes composed [role="slider"] ancestors across assignedSlot and shadow DOM', () => {
  const host = makeEl('my-slider')
  const shadowRoot = { nodeType: 11, host }
  const slider = makeEl('div', { role: 'slider' }, shadowRoot)
  const slot = makeEl('slot', { name: 'thumb' }, shadowRoot)
  slot.parentElement = slider
  const thumb = makeEl('span', { id: 'thumb' })
  thumb.parentElement = host
  thumb.assignedSlot = slot

  const doc = {
    documentElement: { clientWidth: 800, clientHeight: 600 },
    defaultView: {
      getComputedStyle: () => ({ cursor: 'default', userSelect: 'auto', getPropertyValue: () => '' }),
    },
  } as unknown as Document

  assert.equal(forwardsDrag(doc, thumb as unknown as Element, 20, 20), true)
})

// SPDX-FileCopyrightText: Chariox contributors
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

  assert.ok(pointerFocusTarget(label as unknown as Element) === (innerBtn as unknown as HTMLElement))

  // Inert wrapper around <slot> inside shadow DOM blocks pointer focus on slotted button.
  const modalHost = makeEl('my-modal')
  const modalShadow = { nodeType: 11, host: modalHost }
  const inertWrap = makeEl('div', { inert: '' }, modalShadow)
  const modalSlot = makeEl('slot', {}, modalShadow)
  modalSlot.parentElement = inertWrap
  const slottedBtn = makeEl('button', { id: 'sbtn' })
  slottedBtn.parentElement = modalHost
  slottedBtn.assignedSlot = modalSlot

  assert.ok(pointerFocusTarget(slottedBtn as unknown as Element) === null)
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

test('row 2925: forwardsDrag keeps local text selection when pressing beside a headline or in article padding/margins', () => {
  const article = makeEl('article')
  const heading = makeEl('h2')
  heading.parentElement = article
  const paragraph = makeEl('p')
  paragraph.parentElement = article

  const doc = {
    documentElement: { clientWidth: 1440, clientHeight: 900 },
    caretRangeFromPoint: () => null,
    defaultView: {
      getComputedStyle: () => ({ cursor: 'default', userSelect: 'auto', getPropertyValue: () => '' }),
    },
  } as unknown as Document

  assert.equal(forwardsDrag(doc, heading as unknown as Element, 12, 40), false, 'pressing beside a headline must allow native text selection')
  assert.equal(forwardsDrag(doc, paragraph as unknown as Element, 12, 80), false, 'pressing in article padding/gutter must allow native text selection')
  assert.equal(forwardsDrag(doc, article as unknown as Element, 4, 40), false, 'pressing in article container whitespace must allow native text selection')

  const draggable = makeEl('div', { draggable: 'true' })
  assert.equal(forwardsDrag(doc, draggable as unknown as Element, 20, 20), true, 'explicit draggable elements still forward drag')
  const unselectableDoc = {
    documentElement: { clientWidth: 1440, clientHeight: 900 },
    defaultView: {
      getComputedStyle: () => ({ cursor: 'default', userSelect: 'none', getPropertyValue: () => 'none' }),
    },
  } as unknown as Document
  assert.equal(forwardsDrag(unselectableDoc, article as unknown as Element, 20, 20), true, 'user-select:none widgets still forward drag')
})

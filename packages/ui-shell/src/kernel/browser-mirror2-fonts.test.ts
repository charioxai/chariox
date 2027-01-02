// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { Mirror2FontStyle, mirror2DocumentFontsReady, mirror2FontDescriptor } from './browser-mirror2-fonts.js'

test('Mirror2FontStyle falls back to textContent when CSSOM serializes lossy empty longhands', () => {
  let textWrites = 0
  let currentText = ''
  const liveRules = [
    { type: 5, cssText: '@font-face { font-family: "Inter"; src: url("blob:font"); }' },
    { type: 1, selectorText: '.icon', cssText: '.icon { mask-image: ; mask-size: 100% 100%; }', style: { cssText: 'mask-image: ; mask-size: 100% 100%;' } },
  ]
  const liveSheet = { cssRules: liveRules, deleteRule() { throw new Error('must not edit lossy CSSOM') }, insertRule() { throw new Error('must not edit lossy CSSOM') } }
  class FakeCSSStyleSheet {
    cssRules: Array<{ type: number; selectorText?: string; cssText: string; style?: { cssText: string } }> = []
    replaceSync(_text: string) {
      this.cssRules = [
        { type: 5, cssText: '@font-face { font-family: "Inter"; src: url("blob:font"); }' },
        // Chromium serializes `mask: var(--un-icon) no-repeat; mask-size: 100% 100%` with empty longhand `mask-image: ;`.
        { type: 1, selectorText: '.icon', cssText: '.icon { mask-image: ; mask-size: 100% 100%; }', style: { cssText: 'mask-image: ; mask-size: 100% 100%;' } },
      ]
    }
  }
  const node = {
    sheet: liveSheet,
    ownerDocument: { defaultView: { CSSStyleSheet: FakeCSSStyleSheet } },
    get textContent() { return currentText },
    set textContent(next: string) { currentText = next; textWrites += 1 },
  }
  const style = new Mirror2FontStyle(node as unknown as Element)
  style.set('@font-face{font-family:"Inter";src:url("mr:r1")}.icon{--un-icon:url("mr:r2");mask:var(--un-icon) no-repeat;mask-size:100% 100%}')
  // First paint writes textContent.
  style.paint(raw => raw.replace('mr:r1', 'blob:font').replace('mr:r2', 'data:image/svg+xml,'))
  assert.equal(textWrites, 1)
  // Second paint hydrates mr:r2 -> blob:icon. Lossy CSSOM must be rejected so textContent receives the hydrated URL!
  style.paint(raw => raw.replace('mr:r1', 'blob:font').replace('mr:r2', 'blob:icon'))
  assert.equal(textWrites, 2)
  assert.match(currentText, /blob:icon/)
})

test('mirror2DocumentFontsReady handles missing doc.fonts and indexes required digests cleanly', async () => {
  const noFonts = await mirror2DocumentFontsReady({ fonts: undefined } as unknown as Document, ['abc'], new Set())
  assert.deepEqual(noFonts, { ready: true, checkRendered: false })

  let loaded = false
  const faceObj = {
    family: '"Inter"',
    style: 'normal',
    weight: 'normal',
    stretch: 'normal',
    unicodeRange: 'U+0-FF',
    status: 'unloaded',
    async load() { loaded = true; faceObj.status = 'loaded'; return faceObj },
  }
  const face = faceObj as unknown as FontFace
  const desc = mirror2FontDescriptor(face)
  const digestBuf = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(desc))
  const digest = Array.from(new Uint8Array(digestBuf), b => b.toString(16).padStart(2, '0')).join('')
  const fontSet = new Set([face])
  const doc = { fonts: Object.assign(fontSet, { ready: Promise.resolve(fontSet) }) } as unknown as Document

  const ok = await mirror2DocumentFontsReady(doc, [digest], new Set())
  assert.equal(loaded, true)
  assert.deepEqual(ok, { ready: true, checkRendered: false })

  const missing = await mirror2DocumentFontsReady(doc, ['0000'], new Set())
  assert.equal(missing.ready, false)
  assert.equal(missing.checkRendered, false)
})

test('mirror2DocumentFontsReady succeeds when a duplicate-descriptor bucket has one loaded winning face alongside shadowed unloaded placeholders', async () => {
  const shadowed = {
    family: 'Proxima Nova',
    style: 'normal',
    weight: '400',
    stretch: 'normal',
    unicodeRange: 'U+0-10FFFF',
    status: 'unloaded',
    async load() { shadowed.status = 'error'; throw new Error('empty placeholder blob') },
  }
  const winning = {
    family: 'Proxima Nova',
    style: 'normal',
    weight: '400',
    stretch: 'normal',
    unicodeRange: 'U+0-10FFFF',
    status: 'unloaded',
    async load() { winning.status = 'loaded'; return winning },
  }
  const desc = mirror2FontDescriptor(winning as unknown as FontFace)
  const digestBuf = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(desc))
  const digest = Array.from(new Uint8Array(digestBuf), b => b.toString(16).padStart(2, '0')).join('')

  // When both faces fail (neither materialized yet), handover stays held.
  const pending = {
    ...winning,
    status: 'unloaded',
    async load() { pending.status = 'error'; throw new Error('still pending') },
  }
  const pendingSet = new Set([shadowed as unknown as FontFace, pending as unknown as FontFace])
  const pendingDoc = { fonts: Object.assign(pendingSet, { ready: Promise.resolve(pendingSet) }) } as unknown as Document
  const notReady = await mirror2DocumentFontsReady(pendingDoc, [digest], new Set())
  assert.deepEqual(notReady, { ready: false, checkRendered: false, why: 'loading' })

  // Once the winning face loads, the shadowed placeholder must not stall handover.
  shadowed.status = 'unloaded'
  const mixedSet = new Set([shadowed as unknown as FontFace, winning as unknown as FontFace])
  const mixedDoc = { fonts: Object.assign(mixedSet, { ready: Promise.resolve(mixedSet) }) } as unknown as Document
  const ready = await mirror2DocumentFontsReady(mixedDoc, [digest], new Set())
  assert.deepEqual(ready, { ready: true, checkRendered: false })
  assert.equal(winning.status, 'loaded')
})

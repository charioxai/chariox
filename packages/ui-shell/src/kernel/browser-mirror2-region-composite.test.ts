// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { JSDOM } from 'jsdom'
import { compositedSize } from './browser-mirror2-region-composite.js'

function setupVideoScene(overlayStyle: string | null) {
  const dom = new JSDOM('<!doctype html><html><body><div id="wrap"><video id="v"></video></div></body></html>')
  const doc = dom.window.document
  const video = doc.getElementById('v') as HTMLVideoElement
  Object.defineProperty(dom.window, 'innerWidth', { value: 1280, configurable: true })
  Object.defineProperty(dom.window, 'innerHeight', { value: 800, configurable: true })
  video.getBoundingClientRect = () => ({ x: 400, y: 120, left: 400, top: 120, right: 900, bottom: 420, width: 500, height: 300, toJSON() {} }) as DOMRect

  let overlay: HTMLDivElement | null = null
  if (overlayStyle !== null) {
    overlay = doc.createElement('div')
    overlay.id = 'cookie-backdrop'
    overlay.setAttribute('style', overlayStyle)
    doc.body.appendChild(overlay)
  }

  ;(doc as Document & { elementsFromPoint: (x: number, y: number) => Element[] }).elementsFromPoint = (x, y) => {
    const inside = x >= 400 && x <= 900 && y >= 120 && y <= 420
    if (!inside) return [doc.body, doc.documentElement]
    return overlay ? [overlay, video, doc.getElementById('wrap')!, doc.body, doc.documentElement] : [video, doc.getElementById('wrap')!, doc.body, doc.documentElement]
  }
  return { doc, video, overlay }
}

test('Row 1724: translucent cookie-notice cover promotes video to root patch so dark cover is not applied twice', () => {
  // Semi-transparent rgba() cover (e.g. cookie backdrop rgba(0, 0, 0, 0.5))
  const rgba = setupVideoScene('position: fixed; inset: 0; background-color: rgba(0, 0, 0, 0.5);')
  assert.deepEqual(compositedSize(rgba.video, [500, 300], rgba.doc), [500, 300])

  // Solid color with opacity < 1 (OneTrust .onetrust-pc-dark-filter: background: #000; opacity: 0.5)
  const opacity = setupVideoScene('position: fixed; inset: 0; background-color: rgb(0, 0, 0); opacity: 0.5;')
  assert.deepEqual(compositedSize(opacity.video, [500, 300], opacity.doc), [500, 300])

  // Translucent gradient or backdrop-filter cover
  const blur = setupVideoScene('position: fixed; inset: 0; backdrop-filter: blur(4px);')
  assert.deepEqual(compositedSize(blur.video, [500, 300], blur.doc), [500, 300])

  // Dismissing the cookie notice returns video to normal in-element playback
  opacity.overlay!.remove()
  const docWithNoOverlay = opacity.doc as Document & { elementsFromPoint: (x: number, y: number) => Element[] }
  docWithNoOverlay.elementsFromPoint = () => [opacity.video, opacity.doc.getElementById('wrap')!, opacity.doc.body, opacity.doc.documentElement]
  assert.equal(compositedSize(opacity.video, [500, 300], opacity.doc), undefined)
})

test('Row 1724: transparent click wrapper, fully opaque cover, and own region patch do not promote video', () => {
  // Transparent gesture/click wrapper above a video player (YouTube/Vimeo/CNN controls layer)
  const transparent = setupVideoScene('position: absolute; inset: 0; background-color: rgba(0, 0, 0, 0);')
  assert.equal(compositedSize(transparent.video, [500, 300], transparent.doc), undefined)

  // Fully opaque cover (no double-darkening)
  const opaque = setupVideoScene('position: fixed; inset: 0; background-color: rgb(0, 0, 0); opacity: 1;')
  assert.equal(compositedSize(opaque.video, [500, 300], opaque.doc), undefined)

  // Mirror2's own top-layer patch node must never self-trigger overlay detection
  const ownPatch = setupVideoScene('position: fixed; inset: 0; background-color: rgba(0, 0, 0, 0.5);')
  ownPatch.overlay!.setAttribute('data-chariox-region-video', '')
  assert.equal(compositedSize(ownPatch.video, [500, 300], ownPatch.doc), undefined)
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3087: opaque covers above a translucent backdrop must never trigger brightness/contrast inversion,
// and DOM removal of a backdrop must immediately drop any active layers filter without waiting for a new video frame.
import assert from 'node:assert/strict'
import test from 'node:test'
import { withoutLayersFilter } from './browser-mirror2-region-layers.js'
import { openMirror2RegionSurface } from './browser-mirror2-region-surface.js'
import { Mirror2RegionSlots } from './browser-mirror2-region-slots.js'

interface FakeRect {
  left: number
  top: number
  right: number
  bottom: number
  width: number
  height: number
}

const rect = (x: number, y: number, width: number, height: number): FakeRect => ({
  left: x, top: y, right: x + width, bottom: y + height, width, height,
})

const defaultComputed: Record<string, string> = {
  display: 'block', visibility: 'visible', position: 'static', zIndex: 'auto', opacity: '1',
  transform: 'none', rotate: 'none', scale: 'none', filter: 'none', mixBlendMode: 'normal',
  clipPath: 'none', maskImage: 'none', backgroundImage: 'none', backgroundColor: 'rgba(0, 0, 0, 0)',
  borderTopLeftRadius: '0px', borderBottomRightRadius: '0px', pointerEvents: 'auto', isolation: 'auto',
  overflowX: 'visible', overflowY: 'visible',
}

function makeStyleBag() {
  const map = new Map<string, { value: string; priority: string }>()
  return {
    get cssText() {
      return [...map.entries()].map(([k, v]) => `${k}:${v.value}${v.priority ? `!${v.priority}` : ''}`).join(';')
    },
    setProperty(name: string, value: string, priority = '') { map.set(name, { value, priority }) },
    getPropertyValue(name: string) { return map.get(name)?.value ?? '' },
    getPropertyPriority(name: string) { return map.get(name)?.priority ?? '' },
    removeProperty(name: string) { map.delete(name) },
  }
}

function makeLayersDom() {
  const doc: any = { nodeType: 9, documentElement: null, body: null, defaultView: null }
  const win: any = {
    document: doc, innerWidth: 1280, innerHeight: 800, devicePixelRatio: 1, frameElement: null,
    getComputedStyle: (el: any) => ({ ...defaultComputed, ...(el._computed ?? {}) }),
  }
  doc.defaultView = win
  const makeEl = (tag: string, parent: any, r: FakeRect, computed: Record<string, string> = {}) => {
    const style = makeStyleBag()
    const el: any = {
      nodeType: 1, localName: tag, tagName: tag.toUpperCase(), ownerDocument: doc,
      parentElement: parent, parentNode: parent, nextElementSibling: null, children: [] as any[],
      dataset: {} as Record<string, string>, style, _computed: computed, readyState: 4,
      muted: true, autoplay: true, controls: false, srcObject: null,
      play: () => Promise.resolve(), pause() {},
      querySelector: () => null, querySelectorAll: () => [],
      hasAttribute: () => false, getAttribute: () => null, setAttribute() {}, removeAttribute() {},
      addEventListener() {}, removeEventListener() {},
      append(...nodes: any[]) { for (const n of nodes) { n.parentElement = el; n.parentNode = el; el.children.push(n) } },
      _activeFilter: '',
      animate(keyframes: Array<{ filter?: string }>) {
        const css = keyframes[0]?.filter ?? ''
        el._activeFilter = css
        const anim: any = {
          effect: { css },
          pause() {},
          cancel() { if (el._activeFilter === css) el._activeFilter = '' },
        }
        return anim
      },
      getBoundingClientRect: () => r,
      getRootNode: () => doc,
      contains(other: any) { for (let c = other; c; c = c.parentElement) if (c === el) return true; return false },
      get isConnected() { for (let c = el; c; c = c.parentElement) if (c === doc.documentElement) return true; return false },
      remove() {
        if (!el.parentElement) return
        const siblings = el.parentElement.children
        const i = siblings.indexOf(el)
        if (i >= 0) siblings.splice(i, 1)
        el.parentElement = null
        el.parentNode = null
      },
    }
    if (parent) {
      if (parent.children.length) parent.children[parent.children.length - 1].nextElementSibling = el
      parent.children.push(el)
    }
    return el
  }
  const html = makeEl('html', null, rect(0, 0, 1280, 800))
  const head = makeEl('head', html, rect(0, 0, 0, 0))
  const body = makeEl('body', html, rect(0, 0, 1280, 800))
  doc.documentElement = html
  doc.head = head
  doc.body = body
  doc.createElement = (tag: string) => makeEl(tag, null, rect(0, 0, 0, 0))
  doc.querySelector = () => null
  html.append = (...nodes: any[]) => { for (const n of nodes) { n.parentElement = html; n.parentNode = html; html.children.push(n) } }
  head.append = (...nodes: any[]) => { for (const n of nodes) { n.parentElement = head; n.parentNode = head; head.children.push(n) } }
  body.append = (...nodes: any[]) => { for (const n of nodes) { n.parentElement = body; n.parentNode = body; body.children.push(n) } }
  return { doc, win, html, body, makeEl }
}

test('Row 3087: withoutLayersFilter refuses inversion when an opaque cover sits above a translucent backdrop', () => {
  const { doc, body, makeEl } = makeLayersDom()
  const video = makeEl('video', body, rect(100, 100, 600, 360))
  const scrim = makeEl('div', body, rect(0, 0, 1280, 800), { position: 'fixed', backgroundColor: 'rgba(0, 0, 0, 0.75)' })
  const fullModal = makeEl('div', body, rect(0, 0, 1280, 800), { position: 'fixed', backgroundColor: 'rgb(255, 255, 255)' })
  const centerModal = makeEl('div', body, rect(250, 140, 300, 260), { position: 'fixed', backgroundColor: 'rgb(255, 255, 255)' })
  const bottomBanner = makeEl('div', body, rect(0, 360, 1280, 140), { position: 'fixed', backgroundColor: 'rgb(255, 255, 255)' })
  const cornerBadge = makeEl('div', body, rect(105, 105, 32, 24), { position: 'fixed', backgroundColor: 'rgb(255, 255, 255)' })
  const secondCornerBadge = makeEl('div', body, rect(660, 105, 32, 24), { position: 'fixed', backgroundColor: 'rgb(255, 255, 255)' })
  const fadedModal = makeEl('div', body, rect(0, 0, 1280, 800), { position: 'fixed', backgroundColor: 'rgb(255, 255, 255)', opacity: '0.5' })
  const titleText = makeEl('h1', body, rect(100, 100, 600, 360), { position: 'fixed', backgroundColor: 'rgba(0, 0, 0, 0)' })
  const consentIframe = makeEl('iframe', body, rect(0, 0, 1280, 800), { position: 'fixed', backgroundColor: 'rgba(0, 0, 0, 0)' })

  let overlays: any[] = []
  const hitIn = (el: any, x: number, y: number) => {
    const r = el.getBoundingClientRect()
    return x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
  }
  doc.elementsFromPoint = (x: number, y: number) => {
    const stack = [video, body, doc.documentElement]
    if (hitIn(scrim, x, y)) stack.unshift(scrim)
    for (const overlay of overlays) if (hitIn(overlay, x, y)) stack.unshift(overlay)
    return stack
  }

  overlays = []
  assert.equal(withoutLayersFilter(video), 'brightness(4.00000) contrast(1.00000)', 'plain 75% black backdrop inverts by 4x')

  overlays = [titleText]
  assert.equal(withoutLayersFilter(video), 'brightness(4.00000) contrast(1.00000)', 'transparent-bg title preserves scrim inversion')

  overlays = [cornerBadge]
  assert.equal(withoutLayersFilter(video), 'brightness(4.00000) contrast(1.00000)', 'small single-corner badge preserves scrim inversion')

  overlays = [cornerBadge, secondCornerBadge]
  assert.equal(withoutLayersFilter(video), 'brightness(4.00000) contrast(1.00000)', 'two small corner badges preserve scrim inversion')

  overlays = [fadedModal]
  assert.equal(withoutLayersFilter(video), 'brightness(0.88889) contrast(9.00000)', 'semi-transparent cover is treated as a layer, not an opaque cover')

  overlays = [fullModal]
  assert.equal(withoutLayersFilter(video), null, 'full opaque modal over backdrop disables scrim inversion')

  overlays = [centerModal]
  assert.equal(withoutLayersFilter(video), 'brightness(4.00000) contrast(1.00000)', 'partial centered opaque modal keeps scrim inversion so exposed video strips count the backdrop once')

  overlays = [bottomBanner]
  assert.equal(withoutLayersFilter(video), 'brightness(4.00000) contrast(1.00000)', 'partial bottom opaque banner keeps scrim inversion so exposed video top counts the backdrop once')

  overlays = [consentIframe]
  assert.equal(withoutLayersFilter(video), null, 'opaque consent iframe over backdrop disables scrim inversion')
})

test('Row 3087: DOM removal of a backdrop via Mirror2RegionSlots.apply drops the active video layers filter without new frames', async () => {
  const { doc, body, makeEl } = makeLayersDom()
  const video = makeEl('video', body, rect(0, 0, 320, 180))
  const scrim = makeEl('div', body, rect(0, 0, 1280, 800), { position: 'fixed', backgroundColor: 'rgba(0, 0, 0, 0.75)' })

  doc.elementsFromPoint = () => (scrim.isConnected ? [scrim, video, body, doc.documentElement] : [video, body, doc.documentElement])

  const makeCanvas = () => {
    const c: any = {
      width: 320, height: 180, dataset: {} as Record<string, string>, style: makeStyleBag(), ownerDocument: owner,
      getContext: () => ({ clearRect() {}, drawImage() {} }),
      captureStream: () => ({ getVideoTracks: () => [{ requestFrame() {}, stop() {} }], getTracks: () => [{ stop() {} }] }),
    }
    return c
  }
  const owner: any = {
    nodeType: 9,
    defaultView: { devicePixelRatio: 1 },
    createElement: (tag: string) => (tag === 'canvas' ? makeCanvas() : makeEl(tag, null, rect(0, 0, 0, 0))),
  }
  const prevIO = (globalThis as any).IntersectionObserver
  ;(globalThis as any).IntersectionObserver = class FakeIO {
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  let surface: Awaited<ReturnType<typeof openMirror2RegionSurface>> | undefined
  let slots: Mirror2RegionSlots | undefined
  try {
    surface = await openMirror2RegionSurface(video, [320, 180], owner, () => () => {})
    slots = new Mirror2RegionSlots('sub-1', {
      owner,
      record: id => (id === 'n5' ? { id: 'n5', kind: 'tile', size: [320, 180] } as any : undefined),
      node: id => (id === 'n5' ? video : undefined),
      id: n => (n === video ? 'n5' : undefined),
      bind: () => () => {},
    }, () => {})
    slots.add('n5')
    const src = makeCanvas()

    // Present one layered frame while the 75% backdrop is in the DOM -> filter is applied.
    surface.present(src, { x: 0, y: 0, width: 320, height: 180, scale: 1, layered: true })
    assert.equal(video._activeFilter, 'brightness(4.00000) contrast(1.00000)')

    // Remove the backdrop from the mirrored DOM and apply the packet with ZERO new video frames.
    scrim.remove()
    slots.apply({
      subscription_id: 'sub-1', document_id: 'D1', sequence: 2, reset: false,
      device_scale_factor: 1, css_width: 1280, css_height: 800, scroll: [0, 0],
      ops: [{ op: 'children', id: 'n2', nodes: [] } as any],
    } as any)
    assert.equal(video._activeFilter, '', 'removing the backdrop in DOM immediately clears the stuck brightness(4) filter')

    // Re-add backdrop, present a layered frame, then immediately present a non-layered frame within <120 ms.
    body.children.push(scrim)
    scrim.parentElement = body
    scrim.parentNode = body
    slots.apply({
      subscription_id: 'sub-1', document_id: 'D1', sequence: 3, reset: false,
      device_scale_factor: 1, css_width: 1280, css_height: 800, scroll: [0, 0],
      ops: [{ op: 'children', id: 'n2', nodes: [] } as any],
    } as any)
    assert.equal(video._activeFilter, 'brightness(4.00000) contrast(1.00000)')

    surface.present(src, { x: 0, y: 0, width: 320, height: 180, scale: 1 })
    assert.equal(video._activeFilter, '', 'non-layered frame immediately clears the filter without waiting 120 ms')
  } finally {
    surface?.close()
    slots?.close()
    ;(globalThis as any).IntersectionObserver = prevIO
  }
})

test('layered video retiring while partially covered by a fixed cookie notice skips in-place hold still so the notice is never duplicated on scroll', async () => {
  const { doc, body, makeEl } = makeLayersDom()
  const video = makeEl('video', body, rect(40, 200, 500, 500))
  const cookieNotice = makeEl('div', body, rect(0, 480, 460, 220), { position: 'fixed', backgroundColor: 'rgb(255, 255, 255)', opacity: '1' })
  const hitIn = (el: any, x: number, y: number) => {
    const r = el.getBoundingClientRect()
    return x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
  }
  doc.elementsFromPoint = (x: number, y: number) => {
    const stack: any[] = [video, body, doc.documentElement]
    if (cookieNotice.isConnected && hitIn(cookieNotice, x, y)) stack.unshift(cookieNotice)
    return stack
  }

  const clearCalls: Array<[number, number, number, number]> = []
  const makeCanvas = () => {
    const c: any = {
      width: 500, height: 500, dataset: {} as Record<string, string>, style: makeStyleBag(), ownerDocument: owner,
      getContext: () => ({ clearRect(x: number, y: number, w: number, h: number) { clearCalls.push([x, y, w, h]) }, drawImage() {} }),
      toDataURL: (type = 'image/png') => `data:${type};base64,FAKE_FRAME`,
      captureStream: () => ({ getVideoTracks: () => [{ requestFrame() {}, stop() {} }], getTracks: () => [{ stop() {} }] }),
    }
    return c
  }
  const owner: any = {
    nodeType: 9,
    defaultView: { devicePixelRatio: 1 },
    createElement: (tag: string) => (tag === 'canvas' ? makeCanvas() : makeEl(tag, null, rect(0, 0, 0, 0))),
  }
  // Pre-seed the kernel's clean overlay-masked blob tile on the video before retiring under the cookie notice:
  // close() must skip overwriting it with a lagging screen-cutout JPEG hold so the clean blob tile stays visible at 0 ms.
  video.style.setProperty('background-image', 'url("blob:clean-kernel-tile")')
  const surface = await openMirror2RegionSurface(video, [500, 500], owner, () => () => {})
  const src = makeCanvas()
  surface.present(src, { x: 0, y: 0, width: 500, height: 500, scale: 1, layered: true }, { snapshot: () => true } as any)
  surface.close()
  assert.equal(video.style.getPropertyValue('background-image'), 'url("blob:clean-kernel-tile")', 'partially covered layered video must preserve clean kernel blob tile instead of freezing a lagging screen-cutout hold')

  // Even a non-layered plain <video> (layered: false) retiring while covered by a fixed cookie notice must skip the JPEG
  // retirement hold because region video frames come from the host compositor and already contain the notice.
  video.style.removeProperty('background-image')
  const surfacePlain = await openMirror2RegionSurface(video, [500, 500], owner, () => () => {})
  surfacePlain.present(src, { x: 0, y: 0, width: 500, height: 500, scale: 1 }, { snapshot: () => true } as any)
  surfacePlain.close()
  assert.equal(video.style.getPropertyValue('background-image'), '', 'covered non-layered video must not freeze a cookie notice into its in-place hold')

  cookieNotice.remove()
  const controller = makeEl('media-controller', body, rect(40, 200, 500, 500))
  const panel = makeEl('div', null, rect(40, 200, 500, 500), { backgroundColor: 'rgb(30, 30, 30)' })
  controller.shadowRoot = { host: controller, querySelectorAll: () => [panel] }
  panel.getRootNode = () => controller.shadowRoot
  doc.elementsFromPoint = () => [controller, video, body, doc.documentElement]
  const covered = await openMirror2RegionSurface(video, [500, 500], owner, () => () => {})
  covered.present(src, { x: 0, y: 0, width: 500, height: 500, scale: 1, layered: true }, { snapshot: () => true } as any)
  covered.close()
  assert.equal(video.style.getPropertyValue('background-image'), '', 'opaque shadow panel prevents a hold')

  panel._computed.backgroundColor = 'rgba(0, 0, 0, 0)'
  const transparent = await openMirror2RegionSurface(video, [500, 500], owner, () => () => {})
  transparent.present(src, { x: 0, y: 0, width: 500, height: 500, scale: 1, layered: true }, { snapshot: () => true } as any)
  transparent.close()
  assert.match(video.style.getPropertyValue('background-image'), /^url\("data:image\/jpeg/, 'transparent shadow controls keep the hold')

  // Transparent background with painted text (e.g. white time label "0:12") must still block retirement hold.
  video.style.removeProperty('background-image')
  panel._computed.color = 'rgb(255, 255, 255)'
  panel.childNodes = [{ nodeType: 3, nodeValue: '0:12' }]
  const textCovered = await openMirror2RegionSurface(video, [500, 500], owner, () => () => {})
  textCovered.present(src, { x: 0, y: 0, width: 500, height: 500, scale: 1, layered: true }, { snapshot: () => true } as any)
  textCovered.close()
  assert.equal(video.style.getPropertyValue('background-image'), '', 'transparent shadow control with painted text prevents a hold')
  panel.childNodes = []

  // Large (>64, ~150 elements) transparent shadow tree with no painted cover over the film must still keep the hold.
  video.style.removeProperty('background-image')
  const largeTransparent: any[] = [makeEl('style', null, rect(0, 0, 0, 0)), makeEl('slot', null, rect(40, 200, 500, 500))]
  for (let i = 0; i < 150; i++) {
    const n = makeEl('span', null, rect(44 + (i % 10) * 20, 660, 16, 16))
    largeTransparent.push(n)
  }
  controller.shadowRoot = { host: controller, querySelectorAll: () => largeTransparent, elementsFromPoint: () => [] }
  for (const n of largeTransparent) n.getRootNode = () => controller.shadowRoot
  const largeOk = await openMirror2RegionSurface(video, [500, 500], owner, () => () => {})
  largeOk.present(src, { x: 0, y: 0, width: 500, height: 500, scale: 1, layered: true }, { snapshot: () => true } as any)
  largeOk.close()
  assert.match(video.style.getPropertyValue('background-image'), /^url\("data:image\/jpeg/, '150-element transparent shadow tree keeps retirement hold')

  // Painted bottom control bar inside a 150-element shadow tree must prevent a contaminated retirement hold.
  video.style.removeProperty('background-image')
  const bottomBar = makeEl('div', null, rect(40, 660, 500, 40), { backgroundColor: 'rgb(20, 20, 20)' })
  bottomBar.getRootNode = () => controller.shadowRoot
  controller.shadowRoot = { host: controller, querySelectorAll: () => [...largeTransparent, bottomBar], elementsFromPoint: () => [] }
  const barCovered = await openMirror2RegionSurface(video, [500, 500], owner, () => () => {})
  barCovered.present(src, { x: 0, y: 0, width: 500, height: 500, scale: 1, layered: true }, { snapshot: () => true } as any)
  barCovered.close()
  assert.equal(video.style.getPropertyValue('background-image'), '', 'painted bottom bar inside 150-element shadow tree prevents retirement hold')

  // Huge (>600 elements) shadow tree with a real opaque cover must still prevent a contaminated retirement hold.
  video.style.removeProperty('background-image')
  const hugeTransparent: any[] = []
  for (let i = 0; i < 600; i++) {
    const n = makeEl('span', null, rect(40, 200, 10, 10))
    hugeTransparent.push(n)
  }
  const hugeOpaque = makeEl('div', null, rect(40, 200, 500, 500), { backgroundColor: 'rgb(255, 255, 255)' })
  controller.shadowRoot = { host: controller, querySelectorAll: () => [...hugeTransparent, hugeOpaque], elementsFromPoint: () => [hugeOpaque, video, body, doc.documentElement] }
  for (const n of hugeTransparent) n.getRootNode = () => controller.shadowRoot
  hugeOpaque.getRootNode = () => controller.shadowRoot
  const hugeCovered = await openMirror2RegionSurface(video, [500, 500], owner, () => () => {})
  hugeCovered.present(src, { x: 0, y: 0, width: 500, height: 500, scale: 1, layered: true }, { snapshot: () => true } as any)
  hugeCovered.close()
  assert.equal(video.style.getPropertyValue('background-image'), '', 'opaque cover inside huge shadow tree prevents retirement hold')

  // Light-DOM poster/backdrop painted BEHIND the film also appears in shadowRoot.elementsFromPoint() after video:
  // it must be ignored so a transparent shadow control layer keeps its retirement hold.
  video.style.removeProperty('background-image')
  const behindPoster = makeEl('img', body, rect(40, 200, 500, 500))
  controller.shadowRoot = { host: controller, querySelectorAll: () => [makeEl('div', null, rect(40, 200, 500, 500))], elementsFromPoint: () => [controller, video, behindPoster, body, doc.documentElement] }
  const behindOk = await openMirror2RegionSurface(video, [500, 500], owner, () => () => {})
  behindOk.present(src, { x: 0, y: 0, width: 500, height: 500, scale: 1, layered: true }, { snapshot: () => true } as any)
  behindOk.close()
  assert.match(video.style.getPropertyValue('background-image'), /^url\("data:image\/jpeg/, 'poster/background behind video in shadow elementsFromPoint must not block retirement hold')

  // When video is absent from shadowRoot.elementsFromPoint() (idx < 0), behind-film light-DOM elements are ignored
  // while a shadow-local opaque cover still blocks the retirement hold.
  video.style.removeProperty('background-image')
  controller.shadowRoot = { host: controller, querySelectorAll: () => [makeEl('div', null, rect(40, 200, 500, 500))], elementsFromPoint: () => [controller, behindPoster, body, doc.documentElement] }
  const missingVidOk = await openMirror2RegionSurface(video, [500, 500], owner, () => () => {})
  missingVidOk.present(src, { x: 0, y: 0, width: 500, height: 500, scale: 1, layered: true }, { snapshot: () => true } as any)
  missingVidOk.close()
  assert.match(video.style.getPropertyValue('background-image'), /^url\("data:image\/jpeg/, 'missing video in shadow elementsFromPoint still ignores behind-film poster')

  video.style.removeProperty('background-image')
  controller.shadowRoot = { host: controller, querySelectorAll: () => [...hugeTransparent, hugeOpaque], elementsFromPoint: () => [hugeOpaque, body, doc.documentElement] }
  hugeOpaque.getRootNode = () => controller.shadowRoot
  const missingVidCovered = await openMirror2RegionSurface(video, [500, 500], owner, () => () => {})
  missingVidCovered.present(src, { x: 0, y: 0, width: 500, height: 500, scale: 1, layered: true }, { snapshot: () => true } as any)
  missingVidCovered.close()
  assert.equal(video.style.getPropertyValue('background-image'), '', 'missing video in shadow elementsFromPoint still catches shadow-local opaque cover')

  doc.elementsFromPoint = () => [video, body, doc.documentElement]
  const surface2 = await openMirror2RegionSurface(video, [500, 500], owner, () => () => {})
  surface2.present(src, { x: 0, y: 0, width: 500, height: 500, scale: 1, layered: true }, { snapshot: () => true } as any)
  surface2.close()
  assert.match(video.style.getPropertyValue('background-image'), /^url\("data:image\/jpeg/, 'unobstructed video keeps JPEG in-place retirement hold')
})

test('Row 3087: fading backdrop whose final layered frame arrives inside the 120 ms throttle window clears on trailing recheck', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const { doc, body, makeEl } = makeLayersDom()
  const video = makeEl('video', body, rect(0, 0, 320, 180))
  const scrim = makeEl('div', body, rect(0, 0, 1280, 800), { position: 'fixed', backgroundColor: 'rgba(0, 0, 0, 0.75)', opacity: '1' })
  doc.elementsFromPoint = () => [scrim, video, body, doc.documentElement]

  const makeCanvas = () => ({
    width: 320, height: 180, dataset: {} as Record<string, string>, style: makeStyleBag(), ownerDocument: owner,
    getContext: () => ({ clearRect() {}, drawImage() {} }),
    captureStream: () => ({ getVideoTracks: () => [{ requestFrame() {}, stop() {} }], getTracks: () => [{ stop() {} }] }),
  })
  const owner: any = {
    nodeType: 9, defaultView: { devicePixelRatio: 1 },
    createElement: (tag: string) => (tag === 'canvas' ? makeCanvas() : makeEl(tag, null, rect(0, 0, 0, 0))),
  }
  const prevIO = (globalThis as any).IntersectionObserver
  ;(globalThis as any).IntersectionObserver = class FakeIO { observe() {} unobserve() {} disconnect() {} }
  let surface: Awaited<ReturnType<typeof openMirror2RegionSurface>> | undefined
  try {
    surface = await openMirror2RegionSurface(video, [320, 180], owner, () => () => {})
    const src = makeCanvas()
    // First frame applies brightness(4) and sets layersAt = now.
    surface.present(src as any, { x: 0, y: 0, width: 320, height: 180, scale: 1, layered: true })
    assert.equal(video._activeFilter, 'brightness(4.00000) contrast(1.00000)')

    // Backdrop fades via CSS transition to opacity 0 while the final layered frame lands inside the 120 ms throttle window.
    scrim._computed.opacity = '0'
    surface.present(src as any, { x: 0, y: 0, width: 320, height: 180, scale: 1, layered: true })
    // Trailing 250 ms settled recheck must clear the stale brightness(4) filter even with no further frames or DOM ops.
    t.mock.timers.tick(250)
    assert.equal(video._activeFilter, '', 'trailing settled recheck clears filter after CSS-faded backdrop')
  } finally {
    surface?.close()
    ;(globalThis as any).IntersectionObserver = prevIO
  }
})

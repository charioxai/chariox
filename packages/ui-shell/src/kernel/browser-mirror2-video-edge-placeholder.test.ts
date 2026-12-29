// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2842 + Row 3058:
// 1. Ordinary tiles (including <video>) never take a solid black placeholder (only protected masks do),
//    so page backgrounds, fallback images, and posters stay visible until a still or live frame arrives.
// 2. Cropped !directFrame video blits edge-clamp <= 2 CSS px H.264 rounding margins without smearing larger offsets.
// 3. Stale top-layer held retirement frames are released immediately when showTile delivers a fresh still
//    or when a position:fixed viewport region scrolls away from its capture scroll offset.
import assert from 'node:assert/strict'
import test from 'node:test'
import { BrowserMirror2Renderer } from './browser-mirror2.js'
import { openMirror2RegionSurface } from './browser-mirror2-region-surface.js'
import type { Mirror2RegionSlot } from './browser-mirror2-regions.js'
import type { Mirror2Packet, Mirror2Record } from './browser-mirror2-types.js'

function makeStyle() {
  const map = new Map<string, { value: string; priority: string }>()
  return {
    _map: map,
    get cssText() {
      return [...map.entries()].map(([k, v]) => `${k}:${v.value}${v.priority ? `!${v.priority}` : ''}`).join(';')
    },
    set cssText(text: string) {
      map.clear()
      for (const part of text.split(';')) {
        const i = part.indexOf(':')
        if (i <= 0) continue
        const k = part.slice(0, i).trim()
        const raw = part.slice(i + 1).trim()
        const imp = raw.endsWith('!important')
        map.set(k, { value: imp ? raw.slice(0, -10).trim() : raw, priority: imp ? 'important' : '' })
      }
    },
    setProperty(name: string, value: string, priority = '') { map.set(name, { value, priority }) },
    getPropertyValue(name: string) { return map.get(name)?.value ?? '' },
    getPropertyPriority(name: string) { return map.get(name)?.priority ?? '' },
    removeProperty(name: string) { map.delete(name) },
    get visibility() { return map.get('visibility')?.value ?? '' },
    set visibility(v: string) { map.set('visibility', { value: v, priority: '' }) },
  }
}

function makeHarness(options: { compositedVideo?: boolean; withWorkerTrack?: boolean } = {}) {
  const drawCallsByCanvas = new WeakMap<object, Array<{ args: unknown[] }>>()
  const createdCanvases: any[] = []
  let activeObserverCallback: ((entries: any[]) => void) | null = null
  const observedTargets = new Set<any>()

  const prevIO = globalThis.IntersectionObserver
  ;(globalThis as any).IntersectionObserver = class FakeIO {
    constructor(cb: (entries: any[]) => void) { activeObserverCallback = cb }
    observe(target: any) { observedTargets.add(target) }
    unobserve(target: any) { observedTargets.delete(target) }
    disconnect() { observedTargets.clear() }
  }

  const makeEl = (localName: string, doc: any) => {
    const attrs = new Map<string, string>()
    const children: any[] = []
    let popOpen = false
    const style = makeStyle()
    const calls: Array<{ args: unknown[] }> = []
    const el: any = {
      nodeType: 1,
      localName,
      tagName: localName.toUpperCase(),
      namespaceURI: 'http://www.w3.org/1999/xhtml',
      ownerDocument: doc,
      parentElement: null as any,
      parentNode: null as any,
      children,
      childNodes: children,
      dataset: {} as Record<string, string>,
      style,
      muted: true,
      autoplay: true,
      controls: false,
      readyState: 4,
      width: 200,
      height: 100,
      srcObject: null as any,
      get isConnected() {
        let cur = el
        while (cur.parentElement) cur = cur.parentElement
        return cur === doc.documentElement
      },
      append(...nodes: any[]) {
        for (const n of nodes) {
          if (n.parentElement) {
            const idx = n.parentElement.children.indexOf(n)
            if (idx >= 0) n.parentElement.children.splice(idx, 1)
          }
          n.parentElement = el
          n.parentNode = el
          children.push(n)
        }
      },
      remove() {
        if (el.parentElement) {
          const idx = el.parentElement.children.indexOf(el)
          if (idx >= 0) el.parentElement.children.splice(idx, 1)
          el.parentElement = null
          el.parentNode = null
        }
      },
      setAttribute(name: string, value: string) {
        const s = String(value)
        attrs.set(name, s)
        if (name === 'style') style.cssText = s
      },
      getAttribute(name: string) { return attrs.get(name) ?? null },
      hasAttribute(name: string) { return attrs.has(name) },
      removeAttribute(name: string) {
        attrs.delete(name)
        if (name === 'style') style._map.clear()
      },
      toggleAttribute(name: string, force?: boolean) {
        const next = force === undefined ? !attrs.has(name) : force
        if (next) attrs.set(name, '')
        else attrs.delete(name)
        return next
      },
      matches(sel: string) { return sel === ':popover-open' ? popOpen : false },
      showPopover() { popOpen = true },
      hidePopover() { popOpen = false },
      play() { return Promise.resolve() },
      pause() {},
      getBoundingClientRect() { return { x: 0, y: 0, left: 0, top: 0, right: 768, bottom: 650, width: 768, height: 650 } },
      getRootNode() { return doc },
      addEventListener() {},
      removeEventListener() {},
      querySelector() { return null },
      querySelectorAll() { return [] },
      closest() { return null },
      contains(target: any) {
        let cur = target
        while (cur) { if (cur === el) return true; cur = cur.parentElement }
        return false
      },
      getContext() {
        return {
          clearRect() {},
          drawImage(...args: unknown[]) { calls.push({ args }) },
          save() {},
          restore() {},
          translate() {},
        }
      },
      captureStream() { return { getVideoTracks: () => [{ requestFrame() {}, stop() {} }], getTracks: () => [{ stop() {} }] } },
      toDataURL() { return 'data:image/jpeg;base64,AAAA' },
    }
    if (localName === 'canvas') {
      drawCallsByCanvas.set(el, calls)
      createdCanvases.push(el)
    }
    return el
  }

  class FakeVideoFrame {
    displayWidth: number
    displayHeight: number
    constructor(src: any) {
      this.displayWidth = src?.width ?? src?.displayWidth ?? 0
      this.displayHeight = src?.height ?? src?.displayHeight ?? 0
    }
    close() {}
  }

  const scrollListeners = new Set<() => void>()
  const fakeWin: any = {
    innerWidth: 768,
    innerHeight: 842,
    scrollX: 0,
    scrollY: 0,
    frameElement: null,
    addEventListener(type: string, fn: () => void) { if (type === 'scroll') scrollListeners.add(fn) },
    removeEventListener(type: string, fn: () => void) { if (type === 'scroll') scrollListeners.delete(fn) },
    emitScroll(y: number) { fakeWin.scrollY = y; for (const fn of [...scrollListeners]) fn() },
    getComputedStyle(target: any) {
      return {
        position: target.style.getPropertyValue('position') || 'static',
        overflow: 'visible',
        overflowX: 'visible',
        overflowY: 'visible',
        display: 'block',
        visibility: 'visible',
        opacity: '1',
        filter: 'none',
        backdropFilter: 'none',
        transform: options.compositedVideo && target.localName === 'video' ? 'translateZ(0)' : 'none',
        backgroundImage: 'none',
        backgroundColor: 'rgba(0, 0, 0, 0)',
        paddingLeft: '0px',
        paddingTop: '0px',
        borderLeftWidth: '0px',
        borderTopWidth: '0px',
        zIndex: 'auto',
      }
    },
    ...(options.withWorkerTrack
      ? {
          Worker: class {},
          OffscreenCanvas: class {},
          MediaStreamTrackGenerator: class FakeGenerator {
            writable = { getWriter: () => ({ write: () => Promise.resolve(), close: () => Promise.resolve(), abort: () => Promise.resolve() }) }
            stop() {}
          },
          MediaStream: class FakeStream {
            tracks: any[]
            constructor(tracks: any[]) { this.tracks = tracks }
            getTracks() { return this.tracks }
          },
          VideoFrame: FakeVideoFrame,
        }
      : {}),
  }

  const doc: any = {
    nodeType: 9,
    defaultView: fakeWin,
    documentElement: null as any,
    body: null as any,
    head: null as any,
    createElement(tag: string) { return makeEl(tag.toLowerCase(), doc) },
    createElementNS(_ns: string, tag: string) { return makeEl(tag.toLowerCase(), doc) },
    getElementById() { return null },
    querySelector() { return null },
    querySelectorAll() { return [] },
    addEventListener(type: string, fn: () => void) { if (type === 'scroll') scrollListeners.add(fn) },
    removeEventListener(type: string, fn: () => void) { if (type === 'scroll') scrollListeners.delete(fn) },
  }
  const html = makeEl('html', doc)
  const head = makeEl('head', doc)
  const body = makeEl('body', doc)
  html.append(head, body)
  doc.documentElement = html
  doc.head = head
  doc.body = body

  const owner: any = {
    defaultView: fakeWin,
    documentElement: makeEl('html', null),
    createElement(tag: string) { return makeEl(tag.toLowerCase(), owner) },
    addEventListener() {},
    removeEventListener() {},
  }
  owner.documentElement.ownerDocument = owner

  return {
    doc,
    owner,
    html,
    body,
    createdCanvases,
    drawCallsByCanvas,
    emitVisible(targets: any[]) {
      activeObserverCallback?.(targets.map(target => ({
        target,
        isIntersecting: true,
        intersectionRatio: 1,
        intersectionRect: { width: 400, height: 300 },
        boundingClientRect: { width: 400, height: 300 },
      })))
    },
    cleanup() {
      ;(globalThis as any).IntersectionObserver = prevIO
    },
  }
}

test('Row 2842: !directFrame blits edge-clamp <= 2 CSS px H.264 rounding margins without smearing large crop offsets', async () => {
  const h = makeHarness()
  try {
    const video = h.doc.createElement('video')
    h.body.append(video)
    const surface = await openMirror2RegionSurface(video, [768, 650], h.owner, () => () => {}, undefined, false)
    const paintCanvas = h.createdCanvases[1]
    assert.ok(paintCanvas, 'region surface creates paint canvas')
    // apple.com stop1 at DPR=2: y=303 CSS (606 px), visible 347 rounded inward to 346 CSS (692 px) -> 2 px bottomGap.
    surface.present(
      { width: 1536, height: 692 } as HTMLCanvasElement,
      { x: 0, y: 303, width: 768, height: 346, scale: 2 },
    )
    const calls = h.drawCallsByCanvas.get(paintCanvas) ?? []
    assert.equal(calls.length, 2, '!directFrame must emit 1 bottom edge-clamp strip for 1 CSS px rounding margin')
    assert.deepEqual(calls[0]!.args.slice(1), [0, 606, 1536, 692])
    assert.deepEqual(calls[1]!.args.slice(1), [0, 691, 1536, 1, 0, 1298, 1536, 2], 'bottom clamp covers y=1298..1300 only')

    // Large off-crop margin (20 CSS px > 2 CSS px maxClamp) must NOT be smeared into a streak.
    calls.length = 0
    surface.present(
      { width: 1536, height: 654 } as HTMLCanvasElement,
      { x: 0, y: 303, width: 768, height: 327, scale: 2 },
    )
    assert.equal(calls.length, 1, 'large off-crop gap (> 2 CSS px) must not emit edge-clamp streak')
    surface.close(false)
  } finally {
    h.cleanup()
  }
})

test('Row 2842: video tiles keep author background instead of black placeholder while masks stay black, and showTile releases held retirement frames', async () => {
  const h = makeHarness({ compositedVideo: true })
  try {
    const container: any = { ownerDocument: h.owner, append() {}, children: [], toggleAttribute() {} }
    const renderer = new BrowserMirror2Renderer(container, async () => {}) as any
    renderer.frame.contentDocument = h.doc
    renderer.doc = h.doc
    renderer.dom.set('root', h.doc)
    renderer.dom.set('html', h.html)
    renderer.dom.set('body', h.body)

    let latestSlots: Mirror2RegionSlot[] = []
    renderer.bindRegions('sub-3', (slots: Mirror2RegionSlot[]) => { latestSlots = slots }, () => false)

    const maskRec = { id: 'm-secret', parent: 'body', kind: 'mask', tag: 'div', size: [200, 40] } as Mirror2Record
    const maskEl = renderer.create(maskRec, h.doc) as any
    assert.equal(maskEl.style.getPropertyValue('background-color'), 'black', 'protected masks must retain black placeholder')
    assert.equal(maskEl.getAttribute('aria-label'), 'Protected content')

    const rec = { id: 'v-handoff', parent: 'body', kind: 'tile', tag: 'video', size: [400, 300] } as Mirror2Record
    const video = renderer.create(rec, h.doc) as any
    h.body.append(video)

    assert.equal(video.style.getPropertyValue('background-color'), '', 'unpainted <video> tile must never force solid black placeholder')

    renderer.regionSlots.apply({
      document_id: 'doc-1',
      sequence: 1,
      device_scale_factor: 2,
      viewport: [768, 842],
      reset: true,
      ops: [],
    } as unknown as Mirror2Packet)
    h.emitVisible([video])

    const slot = latestSlots.find(s => s.region_id === 'v-handoff')!
    const surface = await slot.open()
    surface.present({ width: 400 * 2, height: 300 * 2 } as HTMLCanvasElement, { x: 0, y: 0, width: 400, height: 300, scale: 2 })
    assert.equal(video.style.getPropertyValue('background-color'), '')

    // Close into held retirement frame (<img data-chariox-region-held> in top layer for HOLD_MS=1500ms).
    surface.close(false)
    const heldImgs = () => h.html.children.filter((c: any) => c.hasAttribute?.('data-chariox-region-held'))
    assert.equal(heldImgs().length, 1, 'close(false) mounts held retirement still in top layer')
    assert.equal(video.dataset.mirrorRegionMode, 'still')

    // Deliver fresh still via showTile() before HOLD_MS expires: held top-layer <img> must be released immediately.
    renderer.showTile({ node_id: 'v-handoff', x: 0, y: 0, width: 400, height: 300, data_base64: 'AAAA' }, video, 'blob:still-1')
    assert.equal(heldImgs().length, 0, 'showTile must release top-layer held retirement frame immediately on still arrival')
    assert.equal(video.style.getPropertyValue('background-color'), '')
    assert.ok(video.style.getPropertyValue('background-image').includes('blob:still-1'))
  } finally {
    h.cleanup()
  }
})

test('Row 3058: retired position:fixed viewport overlay releases held snapshot immediately once the page scrolls away', async () => {
  const h = makeHarness()
  try {
    const wrapper = h.doc.createElement('div')
    wrapper.style.setProperty('position', 'fixed')
    const canvas = h.doc.createElement('canvas')
    wrapper.append(canvas)
    h.body.append(wrapper)
    const surface = await openMirror2RegionSurface(canvas, [768, 842], h.owner, () => () => {}, undefined, true)
    surface.present(
      { width: 768, height: 842 } as HTMLCanvasElement,
      { x: 0, y: 0, width: 768, height: 842, scale: 1 },
    )
    surface.close(false)
    const heldImgs = () => h.html.children.filter((c: any) => c.hasAttribute?.('data-chariox-region-held'))
    assert.equal(heldImgs().length, 1, 'fixed overlay mounts held snapshot while resting at retirement scroll position')

    // Small jitter (< 16 px) keeps the held snapshot; scrolling away (>= 16 px) releases it immediately.
    h.doc.defaultView.emitScroll(8)
    assert.equal(heldImgs().length, 1, 'sub-threshold scroll jitter keeps held snapshot')
    h.doc.defaultView.emitScroll(200)
    assert.equal(heldImgs().length, 0, 'scrolling away must immediately release fixed viewport held snapshot')
  } finally {
    h.cleanup()
  }
})

test('Row 2842: pre-captured video start picture stays visible across region attach until frame 1 draws and kernel CLEAR_STILL eviction frees blob cleanly', async () => {
  const h = makeHarness()
  const revoked: string[] = []
  const origRevoke = URL.revokeObjectURL
  URL.revokeObjectURL = (url: string) => { revoked.push(url) }
  const CLEAR_STILL = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAC0lEQVR4nGNgAAIAAAUAAXpeqz8AAAAASUVORK5CYII='
  try {
    const container: any = { ownerDocument: h.owner, append() {}, children: [], toggleAttribute() {} }
    const renderer = new BrowserMirror2Renderer(container, async () => {}) as any
    renderer.frame.contentDocument = h.doc
    renderer.doc = h.doc
    renderer.dom.set('root', h.doc)
    renderer.dom.set('html', h.html)
    renderer.dom.set('body', h.body)
    renderer.currentSize = [1338, 575]

    // 1. Pre-captured visible video keeps its background-image start picture across openMirror2RegionSurface
    //    (stream requested, mirrorRegionMode === 'still') until present() actually draws frame 1 ('video').
    const visRec = { id: 'v-vis', parent: 'body', kind: 'tile', tag: 'video', size: [400, 300] } as Mirror2Record
    const visEl = renderer.create(visRec, h.doc) as any
    visEl.getBoundingClientRect = () => ({ left: 0, top: 28, right: 400, bottom: 328, width: 400, height: 300, x: 0, y: 28 })
    h.body.append(visEl)
    renderer.showTile({ node_id: 'v-vis', x: 0, y: 0, width: 400, height: 300, data_base64: 'AAAA' }, visEl, 'blob:vis-start')
    assert.ok(visEl.style.getPropertyValue('background-image').includes('blob:vis-start'))

    const surface = await openMirror2RegionSurface(visEl, [400, 300], h.owner, () => () => {}, undefined, false)
    assert.equal(visEl.dataset.mirrorRegionMode, 'still', 'region starts in still mode before first moving frame')
    assert.ok(visEl.style.getPropertyValue('background-image').includes('blob:vis-start'), 'start picture must stay painted while stream is requested and undrawn')

    surface.present({ width: 400, height: 300 } as HTMLCanvasElement, { x: 0, y: 0, width: 400, height: 300, scale: 1 })
    assert.equal(visEl.dataset.mirrorRegionMode, 'video', 'mode flips to video only after first frame draws')
    surface.close(false)

    // 2. Kernel-driven eviction (CLEAR_STILL via tile()) revokes the old video blob immediately, clears background-image,
    //    and allows a revisited still to paint cleanly again.
    const offRec = { id: 'v-off', parent: 'body', kind: 'tile', tag: 'video', size: [400, 300] } as Mirror2Record
    const offEl = renderer.create(offRec, h.doc) as any
    h.body.append(offEl)
    renderer.showTile({ node_id: 'v-off', x: 0, y: 0, width: 400, height: 300, data_base64: 'AAAA' }, offEl, 'blob:off-1')
    assert.ok(offEl.style.getPropertyValue('background-image').includes('blob:off-1'))

    renderer.tile({ node_id: 'v-off', x: 0, y: 0, width: 0, height: 0, data_base64: CLEAR_STILL })
    assert.deepEqual(revoked, ['blob:off-1'], 'kernel CLEAR_STILL eviction must revoke evicted video blob immediately')
    assert.equal(offEl.style.getPropertyValue('background-image'), '', 'evicted video still must clear background-image')

    renderer.showTile({ node_id: 'v-off', x: 0, y: 0, width: 400, height: 300, data_base64: 'AAAA' }, offEl, 'blob:off-revisit')
    assert.ok(offEl.style.getPropertyValue('background-image').includes('blob:off-revisit'), 'revisited video still must paint cleanly after prior eviction')
  } finally {
    URL.revokeObjectURL = origRevoke
    h.cleanup()
  }
})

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
import { BrowserMirror2Renderer, validateMirror2Packet } from './browser-mirror2.js'
import { keepRegionSurfaceLayout, openMirror2RegionSurface } from './browser-mirror2-region-surface.js'
import { Mirror2RegionSlots } from './browser-mirror2-region-slots.js'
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

    // 2. Kernel-driven eviction (CLEAR_STILL via tile()) passes real validateMirror2Packet (1x1, never 0x0),
    //    revokes the old video blob immediately, clears background-image, and allows a revisited still to paint cleanly again.
    const offRec = { id: 'n2', parent: 'n1', kind: 'tile', tag: 'video', size: [400, 300] } as Mirror2Record
    const offEl = renderer.create(offRec, h.doc) as any
    h.body.append(offEl)
    renderer.showTile({ node_id: 'n2', x: 0, y: 0, width: 400, height: 300, data_base64: 'AAAA' }, offEl, 'blob:off-1')
    assert.ok(offEl.style.getPropertyValue('background-image').includes('blob:off-1'))

    const prevRecords = new Map<string, Mirror2Record>([
      ['n1', { id: 'n1', parent: null, kind: 'document' }],
      ['n2', offRec],
    ])
    const baseEvictPacket = {
      wire: 2, subscription_id: 'sub-1', tab_id: 'tab-1', generation: 1, document_id: 'doc-1',
      sequence: 2, base_sequence: 1, reset: false, css_width: 1298, css_height: 634,
      device_scale_factor: 1, scroll: [0, 7200], focused: null, selection: null,
      ops: [], resources: [],
    } as const
    assert.throws(
      () => validateMirror2Packet({ ...baseEvictPacket, tiles: [{ node_id: 'n2', x: 0, y: 0, width: 0, height: 0, data_base64: CLEAR_STILL }] } as any, prevRecords),
      /invalid mirror tile/,
      'viewer validateMirror2Packet must still reject 0x0 CLEAR_STILL tiles',
    )
    const validEvictTile = { node_id: 'n2', x: 0, y: 0, width: 1, height: 1, data_base64: CLEAR_STILL }
    assert.doesNotThrow(
      () => validateMirror2Packet({ ...baseEvictPacket, tiles: [validEvictTile] } as any, prevRecords),
      '1x1 CLEAR_STILL eviction tile must pass validateMirror2Packet',
    )
    renderer.tile(validEvictTile)
    assert.deepEqual(revoked, ['blob:off-1'], 'kernel CLEAR_STILL eviction must revoke evicted video blob immediately')
    assert.equal(offEl.style.getPropertyValue('background-image'), '', 'evicted video still must clear background-image')

    renderer.showTile({ node_id: 'n2', x: 0, y: 0, width: 400, height: 300, data_base64: 'AAAA' }, offEl, 'blob:off-revisit')
    assert.ok(offEl.style.getPropertyValue('background-image').includes('blob:off-revisit'), 'revisited video still must paint cleanly after prior eviction')
  } finally {
    URL.revokeObjectURL = origRevoke
    h.cleanup()
  }
})

test('Row 2842 + #4885/#4896: in-place worker-padded <video> keeps its last live picture in DOM stacking order across geometry_size retire/reopen and off-screen scroll-back until next frame paints', async () => {
  const h = makeHarness({ withWorkerTrack: true })
  const rvfc: { cb: ((at: number, meta: any) => void) | null } = { cb: null }
  try {
    // 1. Apple HomeView y=811 scenario: clipped worker-padded <video> (3008x580) closes on geometry_size retire.
    const video = h.doc.createElement('video')
    video.videoWidth = 3008
    video.videoHeight = 580
    video.readyState = 4
    video.getBoundingClientRect = () => ({ left: -784, top: -34, right: 2224, bottom: 546, width: 3008, height: 580, x: -784, y: -34 })
    video.requestVideoFrameCallback = (cb: (at: number, meta: any) => void) => { rvfc.cb = cb; return 1 }
    video.cancelVideoFrameCallback = () => { rvfc.cb = null }
    video.style.setProperty('background-image', 'url("blob:start-still")', 'important')
    video.style.setProperty('background-position', '0px 0px', 'important')
    video.style.setProperty('background-size', '3008px 580px', 'important')
    h.body.append(video)

    const s1 = await openMirror2RegionSurface(video, [3008, 580], h.owner, () => () => {}, undefined, false)
    assert.ok(s1.sinkFactory, 'in-place video opens with worker track')
    assert.deepEqual(s1.sinkSlotSize, [3008, 580], 'in-place video advertises full slot size for worker padding')
    const src1: any = { width: 1440, height: 546 }
    s1.present(src1, { x: 784, y: 34, width: 1440, height: 546, scale: 1, layered: true }, { sequence: 1, stream: 1, writtenAt: 10, mediaTimestamp: 100 })
    assert.equal(video.dataset.mirrorRegionMode, 'video')

    // Retire on geometry_size (preserveFrame=false): MUST keep last live frame in-place on video, ZERO top-layer popover!
    s1.close(false)
    assert.equal(video.srcObject, null, 'retired stream detaches srcObject')
    assert.equal(h.html.children.filter((c: any) => c.hasAttribute?.('data-chariox-region-held')).length, 0, 'in-place video must NEVER mount a top-layer held popover over sticky bars')
    const heldBg = video.style.getPropertyValue('background-image')
    assert.ok(heldBg.includes('data:image/jpeg;base64,') && heldBg.includes('blob:start-still'), `in-place video must layer last live picture over existing start still, got ${heldBg}`)
    assert.equal(video.style.getPropertyValue('background-position'), '784px 34px, 0px 0px')
    assert.equal(video.style.getPropertyValue('background-size'), '1440px 546px, 3008px 580px')
    assert.equal(video.dataset.charioxVideoHeld, '1')

    // Style/size refresh while retired (active.has(video) === false) must preserve the in-place held picture via keepRegionSurfaceLayout!
    video.style.setProperty('background-image', 'url("blob:start-still-v2")', 'important')
    keepRegionSurfaceLayout(video)
    const afterRefreshBg = video.style.getPropertyValue('background-image')
    assert.ok(afterRefreshBg.includes('data:image/jpeg;base64,') && afterRefreshBg.includes('blob:start-still-v2'), `keepRegionSurfaceLayout must preserve in-place held picture after retirement, got ${afterRefreshBg}`)

    // Reopen + abort before frame 1 arrives (continuous scroll): MUST keep the held picture intact!
    const s2 = await openMirror2RegionSurface(video, [3008, 580], h.owner, () => () => {}, undefined, false)
    assert.equal(video.dataset.charioxVideoHeld, '1', 'opening replacement stream must keep held picture until frame 1 paints')
    s2.close(false)
    assert.equal(video.dataset.charioxVideoHeld, '1', 'aborted reopen before frame 1 must NOT wipe held picture')
    assert.ok(video.style.getPropertyValue('background-image').includes('data:image/jpeg;base64,'))

    // Reopen #3 and present frame 1 + fire requestVideoFrameCallback: restores underlying start picture cleanly!
    const s3 = await openMirror2RegionSurface(video, [3008, 580], h.owner, () => () => {}, undefined, false)
    const src3: any = { width: 1440, height: 527 }
    s3.present(src3, { x: 784, y: 53, width: 1440, height: 527, scale: 1, layered: true }, { sequence: 2, stream: 2, writtenAt: 20, mediaTimestamp: 200 })
    assert.equal(video.dataset.charioxVideoHeld, '1', 'held picture stays until rVFC confirms frame 1 is actually painted')
    assert.ok(rvfc.cb, 'requestVideoFrameCallback registered')
    rvfc.cb(25, { mediaTime: 0.0002, presentationTime: 25, expectedDisplayTime: 25, presentedFrames: 1 })
    assert.equal(video.dataset.charioxVideoHeld, undefined, 'held picture clears once rVFC paints frame 1')
    assert.equal(video.style.getPropertyValue('background-image'), 'url("blob:start-still-v2")', 'restores prior background cleanly')
    s3.close(false)

    // 2. videojs.org scenario: video scrolls completely OFF-SCREEN before close(false), then scrolls back into view.
    const vjs = h.doc.createElement('video')
    vjs.videoWidth = 1000
    vjs.videoHeight = 560
    vjs.readyState = 4
    vjs.getBoundingClientRect = () => ({ left: 0, top: 0, right: 1000, bottom: 560, width: 1000, height: 560, x: 0, y: 0 })
    h.body.append(vjs)
    const vs1 = await openMirror2RegionSurface(vjs, [1000, 560], h.owner, () => () => {}, undefined, false)
    vs1.present({ width: 1000, height: 560 } as any, { x: 0, y: 0, width: 1000, height: 560, scale: 1 }, { sequence: 1, stream: 1, writtenAt: 10, mediaTimestamp: 100 })
    // Scroll off-screen above viewport before closing:
    vjs.getBoundingClientRect = () => ({ left: 0, top: -800, right: 1000, bottom: -240, width: 1000, height: 560, x: 0, y: -800 })
    vs1.close(false)
    assert.equal(vjs.dataset.charioxVideoHeld, '1', 'off-screen retired video must keep its last live picture in-place for scroll-back')
    assert.ok(vjs.style.getPropertyValue('background-image').includes('data:image/jpeg;base64,'), 'off-screen retired video keeps last picture on background-image')
    assert.equal(h.html.children.filter((c: any) => c.hasAttribute?.('data-chariox-region-held')).length, 0, 'zero top-layer popovers for off-screen video')
  } finally {
    h.cleanup()
  }
})

test('Row 3058 / nytimes second pass: kernel CLEAR_STILL eviction revokes PNG blob without wiping inPlaceHeld last-frame snapshot on a previously seen <video>', async () => {
  const h = makeHarness({ withWorkerTrack: true })
  const revoked: string[] = []
  const origRevoke = URL.revokeObjectURL
  URL.revokeObjectURL = (url: string) => { revoked.push(url) }
  const CLEAR_STILL = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAC0lEQVR4nGNgAAIAAAUAAXpeqz8AAAAASUVORK5CYII='
  try {
    const container: any = { ownerDocument: h.owner, append() {}, children: [], toggleAttribute() {} }
    const renderer = new BrowserMirror2Renderer(container, async () => {}) as any
    renderer.frame.contentDocument = h.doc
    const rec = { id: 'n20', parent: 'n1', kind: 'tile', tag: 'video', size: [275, 413] } as Mirror2Record
    const vid = renderer.create(rec, h.doc) as any
    vid.videoWidth = 275
    vid.videoHeight = 413
    vid.readyState = 4
    vid.getBoundingClientRect = () => ({ left: 0, top: 0, right: 275, bottom: 413, width: 275, height: 413, x: 0, y: 0 })
    h.body.append(vid)
    // Pass 1: receives screenshot fallback tile + live region video -> retires off-screen (sets inPlaceHeld).
    renderer.showTile({ node_id: 'n20', x: 0, y: 0, width: 275, height: 413, data_base64: 'AAAA' }, vid, 'blob:nyt-pass1')
    const surf = await openMirror2RegionSurface(vid, [275, 413], h.owner, () => () => {}, undefined, false)
    surf.present({ width: 275, height: 413 } as any, { x: 0, y: 0, width: 275, height: 413, scale: 1 }, { sequence: 1, stream: 1, writtenAt: 10, mediaTimestamp: 100 })
    vid.getBoundingClientRect = () => ({ left: 0, top: -900, right: 275, bottom: -487, width: 275, height: 413, x: 0, y: -900 })
    surf.close(false)
    assert.equal(vid.dataset.charioxVideoHeld, '1', 'off-screen retired video must hold its last live picture')

    // Kernel captures a viewport-clipped bottom sliver (275x48) while the 275x413 video is scrolling off-screen:
    // MUST NOT wipe inPlaceHeld or replace the full 275x413 cached still with a sliver!
    renderer.tile({ node_id: 'n20', x: 0, y: 365, width: 275, height: 48, data_base64: 'AAAA' })
    assert.equal(vid.dataset.charioxVideoHeld, '1', 'viewport-clipped sliver must not wipe inPlaceHeld on a retiring video')
    assert.equal(renderer.tileBoxes.get('n20')?.height, 413, 'viewport-clipped sliver must not replace full 275x413 cached tile')

    // Kernel evicts n20 from its 4-slot offscreen PNG cache with CLEAR_STILL:
    // MUST revoke the PNG blob URL and clear tileUrls, while KEEPING inPlaceHeld so pass 2 never flashes grey!
    renderer.tile({ node_id: 'n20', x: 0, y: 0, width: 1, height: 1, data_base64: CLEAR_STILL })
    assert.deepEqual(revoked, ['blob:nyt-pass1'], 'CLEAR_STILL must still revoke evicted PNG blob')
    assert.equal(renderer.tileUrls.has('n20'), false, 'CLEAR_STILL must keep tileUrls in lockstep with kernel')
    assert.equal(vid.dataset.charioxVideoHeld, '1', 'CLEAR_STILL must NOT wipe inPlaceHeld last-frame snapshot on a previously seen video')
    assert.ok(vid.style.getPropertyValue('background-image').includes('data:image/jpeg;base64,'), 'previously seen video keeps its in-place JPEG frame for pass 2')
    assert.equal(vid.style.getPropertyValue('background-image').includes('blob:nyt-pass1'), false, 'revoked PNG blob must not remain in background-image after CLEAR_STILL')

    // Real Blink CSSOM expands shorthand `style="background:#d8d8d8"` so longhand getPropertyValue('background-image')
    // returns `'initial'` (and similarly for background-repeat/origin/clip/position/size); Blink rejects any
    // comma-separated list containing a CSS-wide keyword (`url(...), initial`). Verify refreshInPlaceHold filters
    // CSS-wide keywords and paints a valid single-layer `url("data:image/jpeg;base64,...")`!
    const blinkRec = { id: 'n21', parent: 'n1', kind: 'tile', tag: 'video', size: [275, 413], attrs: { style: 'background:#d8d8d8;' } } as Mirror2Record
    const blinkVid = renderer.create(blinkRec, h.doc) as any
    blinkVid.videoWidth = 275
    blinkVid.videoHeight = 413
    blinkVid.readyState = 4
    blinkVid.getBoundingClientRect = () => ({ left: 0, top: 0, right: 275, bottom: 413, width: 275, height: 413, x: 0, y: 0 })
    const origSetAttr = blinkVid.setAttribute.bind(blinkVid)
    const origSetProp = blinkVid.style.setProperty.bind(blinkVid.style)
    blinkVid.style.setProperty = (prop: string, val: string, prio?: string) => {
      if (val.includes(',') && /\b(?:initial|inherit|unset|revert|revert-layer)\b/i.test(val)) return // Blink rejects invalid comma-list with CSS-wide keyword
      origSetProp(prop, val, prio)
    }
    blinkVid.setAttribute = (name: string, val: string) => {
      origSetAttr(name, val)
      if (name === 'style' && /\bbackground\s*:/i.test(val)) {
        for (const p of ['background-image', 'background-repeat', 'background-origin', 'background-clip', 'background-position', 'background-size']) {
          origSetProp(p, 'initial', '')
        }
      }
    }
    h.body.append(blinkVid)
    renderer.showTile({ node_id: 'n21', x: 0, y: 0, width: 275, height: 413, data_base64: 'AAAA' }, blinkVid, 'blob:nyt-shorthand')
    const surf2 = await openMirror2RegionSurface(blinkVid, [275, 413], h.owner, () => () => {}, undefined, false)
    surf2.present({ width: 275, height: 413 } as any, { x: 0, y: 0, width: 275, height: 413, scale: 1 }, { sequence: 1, stream: 1, writtenAt: 10, mediaTimestamp: 100 })
    blinkVid.getBoundingClientRect = () => ({ left: 0, top: -900, right: 275, bottom: -487, width: 275, height: 413, x: 0, y: -900 })
    surf2.close(false)
    renderer.tile({ node_id: 'n21', x: 0, y: 0, width: 1, height: 1, data_base64: CLEAR_STILL })
    const blinkBg = blinkVid.style.getPropertyValue('background-image')
    assert.ok(blinkBg.includes('data:image/jpeg;base64,'), `Blink shorthand style="background:#d8d8d8" must keep JPEG hold after CLEAR_STILL, got: ${blinkBg}`)
    assert.equal(blinkBg.includes('initial'), false, `background-image must never mix CSS-wide keyword initial into comma list, got: ${blinkBg}`)
    assert.equal(blinkVid.style.getPropertyValue('background-size'), '275px 413px')
  } finally {
    URL.revokeObjectURL = origRevoke
    h.cleanup()
  }
})

test('Row 3058 / Row 3049: Mirror2RegionSlots.suspendForScroll stays suspended mid-scroll and resumes within 60ms once scroll stops (not 120ms)', async () => {
  const h = makeHarness()
  try {
    const vid = h.doc.createElement('video')
    vid.getBoundingClientRect = () => ({ left: 0, top: 0, right: 480, bottom: 270, width: 480, height: 270, x: 0, y: 0 })
    h.body.append(vid)
    let published: Mirror2RegionSlot[] = []
    let pending = false
    const rec: Mirror2Record = { id: 'n5', parent: 'n1', kind: 'tile', tag: 'video', size: [480, 270] }
    const slots = new Mirror2RegionSlots('sub-1', {
      owner: h.owner,
      record: () => rec,
      node: () => vid,
      id: () => 'n5',
      bind: () => () => {},
      scrollSyncPending: () => pending,
    }, list => { published = list })
    slots.add('n5')
    slots.apply({ document_id: 'd1', sequence: 1, device_scale_factor: 1, ops: [] } as any)
    h.emitVisible([vid])
    assert.equal(published.length, 1)

    // Wheel suspend (32 ms, guarded by wheel.hasActive()): stays suspended at 15ms and resumes by 55ms.
    slots.suspendForScroll(h.doc, 32)
    assert.equal(published.length, 0, 'immediately suspends during wheel scroll')
    await new Promise(r => setTimeout(r, 15))
    assert.equal(published.length, 0, 'still suspended at 15ms while wheel may continue')
    await new Promise(r => setTimeout(r, 40))
    assert.equal(published.length, 1, 'wheel scroll must resume by 55ms after glide stops (not wait 120ms)')

    // Non-wheel scroll (default 64 ms, safe on a 4x slower phone at 20 fps): stays suspended at 35ms and resumes by 85ms.
    slots.suspendForScroll(h.doc)
    assert.equal(published.length, 0, 'immediately suspends during non-wheel scroll')
    await new Promise(r => setTimeout(r, 35))
    assert.equal(published.length, 0, 'non-wheel scroll stays suspended at 35ms so 20-25fps phone scroll frames do not churn')
    await new Promise(r => setTimeout(r, 55))
    assert.equal(published.length, 1, 'non-wheel scroll must resume by 90ms (below old 120ms floor)')
    slots.close()
  } finally {
    h.cleanup()
  }
})

test('Row 3058 / #5156: composited overlay <video> with page text over it does not paint its composited frame into in-place background-image on close', async () => {
  const h = makeHarness({ compositedVideo: true, withWorkerTrack: true })
  try {
    const vid = h.doc.createElement('video')
    vid.videoWidth = 600
    vid.videoHeight = 400
    vid.readyState = 4
    vid.getBoundingClientRect = () => ({ left: 0, top: 0, right: 600, bottom: 400, width: 600, height: 400, x: 0, y: 0 })
    h.body.append(vid)

    const surface = await openMirror2RegionSurface(vid, [600, 400], h.owner, () => () => {}, undefined, true)
    surface.present(
      { width: 600, height: 400 } as any,
      { x: 0, y: 0, width: 600, height: 400, scale: 1, layered: true },
      { sequence: 1, stream: 1, writtenAt: 10, mediaTimestamp: 100 },
    )
    surface.close(false)

    assert.equal(
      vid.dataset.charioxVideoHeld,
      undefined,
      'composited overlay <video> must not set inPlaceHeld (its composited frame already contains overlaid page text)',
    )
    assert.equal(
      vid.style.getPropertyValue('background-image').includes('data:image/'),
      false,
      `composited overlay <video> must not paint a composited JPEG into background-image behind real DOM text, got: ${vid.style.getPropertyValue('background-image')}`,
    )
  } finally {
    h.cleanup()
  }
})

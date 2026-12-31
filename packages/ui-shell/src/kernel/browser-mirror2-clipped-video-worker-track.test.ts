// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Every non-composited clipped <video> (both g.layered === true and !g.layered) stays on `originalVideo`
// in DOM stacking order using worker-side OffscreenCanvas padding (`sinkSlotSize`) so sticky headers,
// popups, controls, subtitles, menus, and cookie banners stay above the video even mid-scroll.
import test from 'node:test'
import assert from 'node:assert/strict'
import { JSDOM } from 'jsdom'
import { openMirror2RegionSurface } from './browser-mirror2-region-surface.js'

function createMirrorHarness(innerWidth = 1326, innerHeight = 574) {
  const dom = new JSDOM('<!doctype html><html><body><div id="player"><video id="v1" style="object-fit: cover; opacity: 0.99"></video><div id="controls" class="ytp-chrome-bottom"></div><video id="v2"></video></div></body></html>', {
    url: 'https://example.test/watch',
  })
  const doc = dom.window.document
  Object.defineProperty(dom.window, 'innerWidth', { value: innerWidth, configurable: true })
  Object.defineProperty(dom.window, 'innerHeight', { value: innerHeight, configurable: true })

  const tracks: Array<{ stopped: boolean; writable: WritableStream<VideoFrame> }> = []
  class FakeMediaStreamTrackGenerator {
    kind: string
    stopped = false
    writable = {
      getWriter: () => ({
        write: () => Promise.resolve(),
        close: () => Promise.resolve(),
        abort: () => Promise.resolve(),
      }),
    } as unknown as WritableStream<VideoFrame>
    constructor(init: { kind: string }) {
      this.kind = init.kind
      tracks.push(this)
    }
    stop() { this.stopped = true }
  }
  class FakeMediaStream {
    tracks: unknown[]
    constructor(list: unknown[]) { this.tracks = list }
    getTracks() { return this.tracks }
    getVideoTracks() { return this.tracks }
  }
  class FakeVideoFrame {
    timestamp: number
    constructor(_src: unknown, opts?: { timestamp?: number }) { this.timestamp = opts?.timestamp ?? 0 }
    close() {}
  }

  Object.assign(dom.window, {
    Worker: class {},
    MediaStreamTrackGenerator: FakeMediaStreamTrackGenerator,
    MediaStream: FakeMediaStream,
    VideoFrame: FakeVideoFrame,
  })

  Object.defineProperty(dom.window.HTMLMediaElement.prototype, 'play', {
    value: () => Promise.resolve(),
    configurable: true,
  })
  Object.defineProperty(dom.window.HTMLMediaElement.prototype, 'pause', {
    value: () => {},
    configurable: true,
  })
  const openPopovers = new WeakSet<Element>()
  ;(dom.window.HTMLElement.prototype as HTMLElement & { showPopover?: () => void; hidePopover?: () => void }).showPopover = function () { openPopovers.add(this) }
  ;(dom.window.HTMLElement.prototype as HTMLElement & { showPopover?: () => void; hidePopover?: () => void }).hidePopover = function () { openPopovers.delete(this) }
  const origMatches = dom.window.Element.prototype.matches
  dom.window.Element.prototype.matches = function (selector: string) {
    if (selector === ':popover-open') return openPopovers.has(this)
    return origMatches.call(this, selector)
  }
  Object.defineProperty(dom.window.HTMLCanvasElement.prototype, 'getContext', {
    value: () => ({ clearRect() {}, drawImage() {}, save() {}, restore() {}, translate() {} }),
    configurable: true,
  })
  Object.defineProperty(dom.window.HTMLCanvasElement.prototype, 'toDataURL', {
    value: () => 'data:image/jpeg;base64,',
    configurable: true,
  })
  Object.defineProperty(dom.window.HTMLCanvasElement.prototype, 'captureStream', {
    value: () => new FakeMediaStream([{ stop() {}, requestFrame() {} }]),
    configurable: true,
  })

  const setRect = (el: Element, rect: { x: number; y: number; width: number; height: number }) => {
    const r = {
      x: rect.x,
      y: rect.y,
      left: rect.x,
      top: rect.y,
      width: rect.width,
      height: rect.height,
      right: rect.x + rect.width,
      bottom: rect.y + rect.height,
      toJSON() { return this },
    }
    Object.defineProperty(el, 'getBoundingClientRect', { value: () => r, configurable: true })
  }

  const player = doc.getElementById('player') as HTMLElement
  const v1 = doc.getElementById('v1') as HTMLVideoElement
  const v2 = doc.getElementById('v2') as HTMLVideoElement
  const controls = doc.getElementById('controls') as HTMLElement
  // Normal YouTube-like clipped video: 960x540 starting at y=57 in a 574px pane (bottom clipped 23px).
  setRect(v1, { x: 24, y: 57, width: 960, height: 540 })
  // Second video completely inside the viewport.
  setRect(v2, { x: 1000, y: 57, width: 300, height: 180 })
  return { dom, doc, player, v1, v2, controls, tracks, setRect, openPopovers }
}

test('unlayered (!g.layered) clipped <video> keeps workerTrack in-place on originalVideo with sinkSlotSize when OffscreenCanvas is available', async () => {
  const { dom, doc, v1, v2, openPopovers, setRect } = createMirrorHarness()
  const initialStyleAttr = v1.getAttribute('style')
  Object.assign(dom.window, { OffscreenCanvas: class {} })

  const surface = await openMirror2RegionSurface(v1, [960, 540], doc, () => () => {})
  let failedErr: unknown = null
  void surface.failed?.catch(e => { failedErr = e })

  const writtenExact: unknown[] = []
  try {
    assert.equal(typeof surface.sinkFactory, 'function', 'clipped !g.layered <video> keeps worker-direct sinkFactory on originalVideo')
    assert.deepEqual((surface as { sinkSlotSize?: readonly [number, number] }).sinkSlotSize, [960, 540], 'exposes full slot size for worker OffscreenCanvas padding')
    assert.equal(v1.dataset.charioxRegionTransport, 'worker-generator')

    const source = { width: 960, height: 516 } as HTMLCanvasElement
    surface.present(source, { x: 0, y: 0, width: 960, height: 516, scale: 1 }, { sequence: 1, stream: 1, writtenAt: 100, mediaTimestamp: 1000 })
    // Exact repair frame (no writtenAt) pads onto 960x540 before writeFrame.
    surface.present(source, { x: 0, y: 24, width: 960, height: 516, scale: 1 }, { sequence: 2, stream: 1, exact: true, writeFrame: f => writtenExact.push(f) })
    await Promise.resolve()

    assert.equal(failedErr, null, 'unlayered clipped <video> stays on originalVideo without reopening')
    assert.equal(doc.documentElement.querySelectorAll(':scope > video[data-chariox-region-video]').length, 0, 'zero top-layer overlays above controls/menus/banners')
    assert.equal(openPopovers.has(v1), false)
    assert.equal(v1.getAttribute('style'), initialStyleAttr, 'zero mutation to page <video> styles')
    assert.equal(writtenExact.length, 1, 'exact repair forwarded through writeFrame')

    // Unclipped !g.layered video scrolling clipped also stays live without reopening.
    const surf2 = await openMirror2RegionSurface(v2, [300, 180], doc, () => () => {})
    let failed2: unknown = null
    void surf2.failed?.catch(e => { failed2 = e })
    try {
      setRect(v2, { x: 1000, y: 450, width: 300, height: 180 })
      const clipped2 = { width: 300, height: 124 } as HTMLCanvasElement
      surf2.present(clipped2, { x: 0, y: 0, width: 300, height: 124, scale: 1 }, { sequence: 1, stream: 2, writtenAt: 120, mediaTimestamp: 2000 })
      await Promise.resolve()
      assert.equal(failed2, null, 'scrolling unlayered video clipped stays on padded workerTrack with zero reopen')
      assert.equal(doc.documentElement.querySelectorAll(':scope > video[data-chariox-region-video]').length, 0)
    } finally {
      surf2.close()
    }
  } finally {
    surface.close()
  }
})

test('clipped <video> with g.layered === undefined (DirectVideoCapture) never mounts a top-layer popover overlay above controls/menus', async () => {
  const { doc, v1, openPopovers } = createMirrorHarness()
  let failedErr: unknown = null

  const surface = await openMirror2RegionSurface(v1, [960, 540], doc, () => () => {})
  void surface.failed?.catch(e => { failedErr = e })

  try {
    const source = { width: 960, height: 516 } as HTMLCanvasElement
    // Raw DirectVideoCapture frame: layered is undefined.
    surface.present(source, { x: 0, y: 0, width: 960, height: 516, scale: 1 }, { sequence: 1, stream: 1 })
    surface.present(source, { x: 0, y: 0, width: 960, height: 516, scale: 1 }, { sequence: 2, stream: 1 })
    await Promise.resolve()

    assert.equal(failedErr, null, 'unlayered clipped <video> stays on originalVideo without reopening')
    const overlays = doc.documentElement.querySelectorAll(':scope > video[data-chariox-region-video]')
    assert.equal(overlays.length, 0, 'DirectVideoCapture (!g.layered) must not mount a top-layer overlay above controls/menus/banners')
    assert.equal(openPopovers.has(v1), false)
  } finally {
    surface.close()
  }
})

test('clipped <video> with g.layered === true stays in-place on worker-padded path, never mutates page video styles, and survives hover/controls/second video', async () => {
  const { dom, doc, player, v1, v2, controls, openPopovers } = createMirrorHarness()
  Object.assign(dom.window, { OffscreenCanvas: class {} })
  const initialStyleAttr = v1.getAttribute('style')
  const initialMuted = v1.muted
  const initialAutoplay = v1.autoplay
  const initialControls = v1.controls

  const surf1 = await openMirror2RegionSurface(v1, [960, 540], doc, () => () => {})
  const surf2 = await openMirror2RegionSurface(v2, [300, 180], doc, () => () => {})
  let failed1: unknown = null
  let failed2: unknown = null
  void surf1.failed?.catch(e => { failed1 = e })
  void surf2.failed?.catch(e => { failed2 = e })

  try {
    assert.equal(typeof surf1.sinkFactory, 'function', 'layered clipped <video> keeps worker-direct sinkFactory on originalVideo')
    assert.deepEqual((surf1 as { sinkSlotSize?: readonly [number, number] }).sinkSlotSize, [960, 540])
    assert.equal(typeof surf2.sinkFactory, 'function')

    const src1 = { width: 960, height: 516 } as HTMLCanvasElement
    const src2 = { width: 300, height: 180 } as HTMLCanvasElement
    surf1.present(src1, { x: 0, y: 0, width: 960, height: 516, scale: 1, layered: true }, { sequence: 1, stream: 1, writtenAt: 100, mediaTimestamp: 1000 })
    surf2.present(src2, { x: 0, y: 0, width: 300, height: 180, scale: 1, layered: true }, { sequence: 1, stream: 2, writtenAt: 101, mediaTimestamp: 1001 })

    assert.equal(doc.documentElement.querySelectorAll(':scope > video[data-chariox-region-video]').length, 0, 'zero top-layer overlays mounted for layered clipped <video>')
    assert.equal(openPopovers.has(v1), false)
    assert.equal(v1.dataset.charioxRegionTransport, 'worker-generator')
    assert.equal(v1.getAttribute('style'), initialStyleAttr)

    // 30 hover + progress bar DOM/style mutations while both videos play -> zero reopenings.
    for (let i = 0; i < 30; i++) {
      player.className = i % 2 === 0 ? 'html5-video-player ytp-hover' : 'html5-video-player ytp-autohide'
      controls.setAttribute('style', `opacity:${i % 2}; width:${10 + i * 3}%`)
      v1.setAttribute('style', `object-fit: cover; opacity: ${0.98 + (i % 2) * 0.01}`)
      surf1.present(src1, { x: 0, y: 0, width: 960, height: 516, scale: 1, layered: true }, { sequence: i + 2, stream: 1, writtenAt: 120 + i * 16, mediaTimestamp: 2000 + i * 16667 })
      surf2.present(src2, { x: 0, y: 0, width: 300, height: 180, scale: 1, layered: true }, { sequence: i + 2, stream: 2, writtenAt: 121 + i * 16, mediaTimestamp: 2001 + i * 16667 })
      await Promise.resolve()
    }

    assert.equal(failed1, null, 'hover/progress-bar/style updates must cause zero reopenings on layered clipped video')
    assert.equal(failed2, null, 'second video must stay live with zero reopenings')
    assert.equal(doc.documentElement.querySelectorAll(':scope > video[data-chariox-region-video]').length, 0)
  } finally {
    surf1.close()
    surf2.close()
  }
  assert.equal(v1.muted, initialMuted)
  assert.equal(v1.autoplay, initialAutoplay)
  assert.equal(v1.controls, initialControls)
})

test('clipped <video> without OffscreenCanvas falls back to in-place offset surface on originalVideo and clears fallback on unclip/fullscreen', async () => {
  const { doc, v2, setRect } = createMirrorHarness()
  // Without OffscreenCanvas, unclipped v2 starts on workerTrack without sinkSlotSize.
  const surfA = await openMirror2RegionSurface(v2, [300, 180], doc, () => () => {})
  let reopenErr: unknown = null
  void surfA.failed?.catch(e => { reopenErr = e })
  assert.equal(typeof surfA.sinkFactory, 'function')
  assert.equal((surfA as { sinkSlotSize?: readonly [number, number] }).sinkSlotSize, undefined)

  // Scrolling v2 clipped without OffscreenCanvas falls back to in-place offset surface (still zero top-layer overlay).
  setRect(v2, { x: 1000, y: 450, width: 300, height: 180 })
  const clippedSrc = { width: 300, height: 124 } as HTMLCanvasElement
  surfA.present(clippedSrc, { x: 0, y: 0, width: 300, height: 124, scale: 1, layered: true }, { sequence: 1, stream: 1, writtenAt: 200, mediaTimestamp: 5000 })
  await Promise.resolve()
  assert.equal((reopenErr as { localSurfaceReopen?: boolean } | null)?.localSurfaceReopen, true)
  assert.equal(doc.documentElement.querySelectorAll(':scope > video[data-chariox-region-video]').length, 0)

  const surfClipped = await openMirror2RegionSurface(v2, [300, 180], doc, () => () => {})
  try {
    assert.equal(surfClipped.sinkFactory, undefined, 'fallback without OffscreenCanvas uses in-place offset writer')
    surfClipped.present(clippedSrc, { x: 0, y: 0, width: 300, height: 124, scale: 1, layered: true }, { sequence: 2, stream: 2 })
    assert.equal(doc.documentElement.querySelectorAll(':scope > video[data-chariox-region-video]').length, 0)
  } finally {
    surfClipped.close()
  }

  // Video scrolls back into view / enters fullscreen -> clears fallback and returns to in-place workerTrack!
  setRect(v2, { x: 0, y: 0, width: 1326, height: 574 })
  const surfFullscreen = await openMirror2RegionSurface(v2, [1326, 574], doc, () => () => {})
  try {
    assert.equal(typeof surfFullscreen.sinkFactory, 'function', 'fullscreen/unclipped video keeps workerTrack in-place')
    const fsSrc = { width: 1326, height: 574 } as HTMLCanvasElement
    surfFullscreen.present(fsSrc, { x: 0, y: 0, width: 1326, height: 574, scale: 1 }, { sequence: 4, stream: 3, writtenAt: 240, mediaTimestamp: 7000 })
    assert.equal(doc.documentElement.querySelectorAll(':scope > video[data-chariox-region-video]').length, 0)
  } finally {
    surfFullscreen.close()
  }
})

test('layered (g.layered=true) clipped <video> under sticky bar, popup, and cookie banner stays in-place on worker-padded path during local scroll ahead of picture', async () => {
  const { dom, doc, v1, openPopovers, setRect } = createMirrorHarness(1298, 634)
  Object.assign(dom.window, { OffscreenCanvas: class {} })

  const stickyNav = doc.createElement('header')
  stickyNav.id = 'sticky-nav'
  stickyNav.setAttribute('style', 'position: sticky; top: 0; height: 44px; z-index: 9999')
  const popupMenu = doc.createElement('div')
  popupMenu.id = 'popup-menu'
  popupMenu.setAttribute('style', 'position: fixed; top: 80px; right: 20px; width: 220px; height: 180px; z-index: 10000')
  const cookieBanner = doc.createElement('div')
  cookieBanner.id = 'cookie-banner'
  cookieBanner.setAttribute('style', 'position: fixed; bottom: 0; left: 0; right: 0; height: 96px; z-index: 10001')
  doc.body.prepend(stickyNav)
  doc.body.append(popupMenu, cookieBanner)

  // Horizontally clipped hero <video> (3008x580 in 1298x634 viewport, like apple.com) starting below sticky bar.
  const initialStyleAttr = v1.getAttribute('style')
  setRect(v1, { x: -855, y: 44, width: 3008, height: 580 })
  setRect(stickyNav, { x: 0, y: 0, width: 1298, height: 44 })
  setRect(popupMenu, { x: 1058, y: 80, width: 220, height: 180 })
  setRect(cookieBanner, { x: 0, y: 538, width: 1298, height: 96 })

  const surface = await openMirror2RegionSurface(v1, [3008, 580], doc, () => () => {})
  let failedErr: unknown = null
  void surface.failed?.catch(e => { failedErr = e })

  try {
    assert.equal(typeof surface.sinkFactory, 'function', 'layered clipped <video> keeps worker-direct sinkFactory on originalVideo')
    assert.deepEqual((surface as { sinkSlotSize?: readonly [number, number] }).sinkSlotSize, [3008, 580], 'exposes full slot size for worker OffscreenCanvas padding')
    assert.equal(v1.dataset.charioxRegionTransport, 'worker-generator')

    const croppedSource = { width: 1298, height: 580 } as HTMLCanvasElement
    // Simulate local viewer scrolling v1 upward under stickyNav ahead of kernel XShm crop updates.
    for (const [idx, localY] of [44, 10, -24, -80, -140].entries()) {
      setRect(v1, { x: -855, y: localY, width: 3008, height: 580 })
      surface.present(
        croppedSource,
        { x: 855, y: 0, width: 1298, height: 580, scale: 1, layered: true },
        { sequence: idx + 1, stream: 1, writtenAt: 100 + idx * 16, mediaTimestamp: 1000 + idx * 16667 },
      )
      await Promise.resolve()
      assert.equal(failedErr, null, `frame ${idx}: layered clipped <video> must stay in-place without reopening into a top-layer popover`)
      assert.equal(doc.documentElement.querySelectorAll(':scope > video[data-chariox-region-video]').length, 0, `frame ${idx}: no top-layer root overlay may cover sticky bar, popup, or cookie banner`)
      assert.equal(openPopovers.has(v1), false, `frame ${idx}: originalVideo must not enter top-layer popover`)
      assert.equal(v1.getAttribute('style'), initialStyleAttr, `frame ${idx}: page <video> styles must stay untouched`)
    }

    // Also verify switching between layered=true and layered=undefined stays in-place with zero top-layer overlay.
    surface.present(
      croppedSource,
      { x: 855, y: 0, width: 1298, height: 580, scale: 1 },
      { sequence: 6, stream: 1, writtenAt: 196, mediaTimestamp: 85000 },
    )
    await Promise.resolve()
    assert.equal(failedErr, null)
    assert.equal(doc.documentElement.querySelectorAll(':scope > video[data-chariox-region-video]').length, 0)
  } finally {
    surface.close()
  }
})

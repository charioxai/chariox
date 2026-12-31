// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { JSDOM } from 'jsdom'
import { BrowserMirror2Renderer, type Mirror2Packet } from '../kernel/browser-mirror2.js'
import { BrowserNavigationTransition, type NavigationDisplay } from './page-navigation.js'

const pause = (ms: number) => new Promise(resolve => setTimeout(resolve, ms))

test('Row 2780: seedVideoTilesFromPreview crops preview canvas into unbacked visible <video> tiles without clobbering posters, live region video, or offscreen videos', async () => {
  const dom = new JSDOM('<!doctype html><body><div id="host"></div></body>')
  const { window } = dom
  const { document } = window
  const container = document.getElementById('host') as HTMLElement

  const drawCalls: Array<readonly number[]> = []
  const origCreate = document.createElement.bind(document)
  const fakeDataUrl = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=='
  document.createElement = ((tag: string, options?: ElementCreationOptions) => {
    const el = origCreate(tag, options)
    if (tag.toLowerCase() === 'canvas') {
      ;(el as unknown as { getContext: unknown }).getContext = () => ({
        drawImage: (_src: unknown, sx: number, sy: number, sw: number, sh: number, dx: number, dy: number, dw: number, dh: number) => {
          drawCalls.push([sx, sy, sw, sh, dx, dy, dw, dh])
        },
      })
      ;(el as unknown as { toDataURL: unknown }).toDataURL = () => fakeDataUrl
    }
    return el
  }) as typeof document.createElement

  const renderer = new BrowserMirror2Renderer(container, async () => {})
  const internal = renderer as unknown as {
    doc: Document
    dom: Map<string, Node>
    records: Map<string, Record<string, unknown>>
    resources: Map<string, string>
    tileUrls: Map<string, string>
    currentSize: [number, number]
    opaqueLayout(record: Record<string, unknown>, element: Element): void
  }
  internal.doc = document
  internal.currentSize = [1280, 720]

  const videoVisible = document.createElement('video')
  videoVisible.getBoundingClientRect = () => ({ left: 100, top: 80, right: 740, bottom: 440, width: 640, height: 360, x: 100, y: 80, toJSON() {} })
  document.body.append(videoVisible)
  const recVisible = { id: 'n10', parent: 'n2', kind: 'tile', tag: 'video', size: [640, 360] as [number, number] }
  internal.dom.set('n10', videoVisible)
  internal.records.set('n10', recVisible)
  internal.opaqueLayout(recVisible, videoVisible)
  assert.equal(videoVisible.style.getPropertyValue('background-color'), '', 'post-Row 2961: unbacked <video> has no black placeholder')

  const videoWithPoster = document.createElement('video')
  videoWithPoster.getBoundingClientRect = () => ({ left: 10, top: 10, right: 260, bottom: 169, width: 250, height: 159, x: 10, y: 10, toJSON() {} })
  document.body.append(videoWithPoster)
  internal.resources.set('res-poster', 'blob:poster-url')
  const recPoster = { id: 'n11', parent: 'n2', kind: 'tile', tag: 'video', size: [250, 159] as [number, number], res: 'res-poster' }
  internal.dom.set('n11', videoWithPoster)
  internal.records.set('n11', recPoster)
  internal.opaqueLayout(recPoster, videoWithPoster)

  const videoOffscreen = document.createElement('video')
  videoOffscreen.getBoundingClientRect = () => ({ left: 100, top: 1200, right: 740, bottom: 1560, width: 640, height: 360, x: 100, y: 1200, toJSON() {} })
  document.body.append(videoOffscreen)
  const recOffscreen = { id: 'n12', parent: 'n2', kind: 'tile', tag: 'video', size: [640, 360] as [number, number] }
  internal.dom.set('n12', videoOffscreen)
  internal.records.set('n12', recOffscreen)
  internal.opaqueLayout(recOffscreen, videoOffscreen)

  const videoAlreadyLive = document.createElement('video')
  videoAlreadyLive.dataset.mirrorRegionMode = 'video'
  videoAlreadyLive.getBoundingClientRect = () => ({ left: 760, top: 80, right: 1200, bottom: 320, width: 440, height: 240, x: 760, y: 80, toJSON() {} })
  document.body.append(videoAlreadyLive)
  const recLive = { id: 'n13', parent: 'n2', kind: 'tile', tag: 'video', size: [440, 240] as [number, number] }
  internal.dom.set('n13', videoAlreadyLive)
  internal.records.set('n13', recLive)
  internal.opaqueLayout(recLive, videoAlreadyLive)

  const previewCanvas = document.createElement('canvas') as HTMLCanvasElement
  previewCanvas.width = 2560
  previewCanvas.height = 1440

  const seed = (renderer as unknown as { seedVideoTilesFromPreview?: (canvas: HTMLCanvasElement, snapshotPreview?: (ctx: CanvasRenderingContext2D) => boolean) => number }).seedVideoTilesFromPreview
  assert.equal(typeof seed, 'function', 'BrowserMirror2Renderer must expose seedVideoTilesFromPreview')
  const seeded = seed!.call(renderer, previewCanvas)
  assert.equal(seeded, 1, 'only the unbacked visible <video> is seeded from preview')
  assert.equal(drawCalls.length, 1)
  assert.deepEqual(drawCalls[0], [200, 160, 1280, 720, 0, 0, 1280, 720], 'crops DPR2 preview canvas at exact video viewport rect')
  assert.equal(internal.tileUrls.get('n10'), fakeDataUrl)
  assert.match(videoVisible.style.getPropertyValue('background-image'), /data:image\/png;base64/)
  assert.equal(videoVisible.style.getPropertyValue('background-color'), '')
  assert.equal(internal.tileUrls.has('n11'), false, 'video with poster is not overwritten')
  assert.equal(internal.tileUrls.has('n12'), false, 'offscreen video is not seeded')
  assert.equal(internal.tileUrls.has('n13'), false, 'video already presenting live region video is not seeded')

  renderer.close()
  window.close()
})

test('Row 2780: BrowserNavigationTransition seeds visible <video> tiles from preview composite before hiding preview on handover', async () => {
  const dom = new JSDOM('<!doctype html><body><div id="mirror"></div><canvas id="preview"></canvas></body>')
  const { window } = dom
  const { document } = window
  const container = document.getElementById('mirror') as HTMLElement
  const canvas = document.getElementById('preview') as HTMLCanvasElement
  canvas.width = 1280
  canvas.height = 720

  const events: string[] = []
  let hiddenBeforeSeed: boolean | undefined
  let seededCanvas: HTMLCanvasElement | undefined

  const origHiddenDesc = Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, 'hidden')!
  Object.defineProperty(canvas, 'hidden', {
    configurable: true,
    get() { return origHiddenDesc.get!.call(this) },
    set(v: boolean) {
      events.push(`canvas.hidden=${v}`)
      origHiddenDesc.set!.call(this, v)
    },
  })

  const docId = 'doc-video-1'
  const startPacket: Mirror2Packet = {
    wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: docId,
    sequence: 1, base_sequence: null, reset: true, snapshot_complete: false,
    scroll: [0, 0], focused: null, selection: null,
    resources: [], tiles: [], css_width: 1280, css_height: 720, device_scale_factor: 1,
  }
  const packet: Mirror2Packet = {
    wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: docId,
    sequence: 2, base_sequence: 1, reset: false, snapshot_complete: true,
    scroll: [0, 0], focused: null, selection: null,
    resources: [], tiles: [], css_width: 1280, css_height: 720, device_scale_factor: 1,
  }

  const snapshot = (_ctx: CanvasRenderingContext2D) => true
  let seededSnapshot: ((ctx: CanvasRenderingContext2D) => boolean) | undefined
  let nextCalls = 0
  let stopNext: (() => void) | undefined
  const display = {
    documentId: docId,
    viewport: { width: 1280, height: 720 },
    snapshot,
    async next() {
      nextCalls++
      if (nextCalls === 1) return true
      return new Promise<void>(resolve => { stopNext = resolve })
    },
    async input() { return {} },
    async close() { stopNext?.() },
  } as NavigationDisplay

  const mirror = {
    renderer: {
      documentId: docId,
      frame: document.createElement('iframe'),
      async readyForHandover() { return true },
      viewportFilled() { return true },
      viewportPlaced() { return true },
      handover() { events.push('handover') },
      seedVideoTilesFromPreview(c: HTMLCanvasElement, snap?: (ctx: CanvasRenderingContext2D) => boolean) {
        hiddenBeforeSeed = canvas.hidden
        seededCanvas = c
        seededSnapshot = snap
        events.push('seedVideoTilesFromPreview')
        return 1
      },
    },
    async synchronize() { return packet },
  }

  const transition = new BrowserNavigationTransition({
    canvas,
    container,
    mirror: () => mirror,
    attach: async () => display,
    video: () => { events.push('video') },
    mirrorPaint: () => { events.push('mirrorPaint') },
    diagnostic: () => {},
  })

  transition.begin(startPacket)
  await pause(20)
  transition.packet(packet)
  await pause(40)

  assert.equal(seededCanvas, canvas, 'handover must pass live preview canvas to seedVideoTilesFromPreview')
  assert.equal(seededSnapshot, snapshot, 'handover must pass display.snapshot so VideoSink frames are composited')
  assert.equal(hiddenBeforeSeed, false, 'preview canvas must still be visible (not yet hidden) when cropping video tiles')
  const seedIdx = events.indexOf('seedVideoTilesFromPreview')
  const hideIdx = events.indexOf('canvas.hidden=true')
  assert.ok(seedIdx >= 0 && hideIdx > seedIdx, `seedVideoTilesFromPreview must run before canvas.hidden=true, events=${JSON.stringify(events)}`)

  await transition.close()
  window.close()
})

test('Row 2780: seedVideoTilesFromPreview composites through display.snapshot when preview canvas is transparent during VideoSink playback', async () => {
  const dom = new JSDOM('<!doctype html><body><div id="host"></div></body>')
  const { window } = dom
  const { document } = window
  const container = document.getElementById('host') as HTMLElement

  const origCreate = document.createElement.bind(document)
  const videoPixelTag = Symbol('videoSinkPixels')
  const cropSources: unknown[] = []
  let snapshotCalls = 0

  document.createElement = ((tag: string, options?: ElementCreationOptions) => {
    const el = origCreate(tag, options)
    if (tag.toLowerCase() === 'canvas') {
      const canvasEl = el as HTMLCanvasElement & { [videoPixelTag]?: boolean }
      ;(canvasEl as unknown as { getContext: unknown }).getContext = () => ({
        canvas: canvasEl,
        drawImage: (src: unknown) => {
          cropSources.push(src)
          if (src && (src as { [videoPixelTag]?: boolean })[videoPixelTag]) canvasEl[videoPixelTag] = true
        },
        fillRect: () => {
          canvasEl[videoPixelTag] = true
        },
      })
      ;(canvasEl as unknown as { toDataURL: unknown }).toDataURL = () =>
        canvasEl[videoPixelTag]
          ? 'data:image/png;base64,VIDEO_SINK_FRAME_PIXELS'
          : 'data:image/png;base64,TRANSPARENT_CANVAS_ONLY'
    }
    return el
  }) as typeof document.createElement

  const renderer = new BrowserMirror2Renderer(container, async () => {})
  const internal = renderer as unknown as {
    doc: Document
    dom: Map<string, Node>
    records: Map<string, Record<string, unknown>>
    tileUrls: Map<string, string>
    currentSize: [number, number]
    opaqueLayout(record: Record<string, unknown>, element: Element): void
  }
  internal.doc = document
  internal.currentSize = [1280, 720]

  const video = document.createElement('video')
  video.getBoundingClientRect = () => ({ left: 40, top: 60, right: 680, bottom: 420, width: 640, height: 360, x: 40, y: 60, toJSON() {} })
  document.body.append(video)
  const rec = { id: 'n20', parent: 'n2', kind: 'tile', tag: 'video', size: [640, 360] as [number, number] }
  internal.dom.set('n20', video)
  internal.records.set('n20', rec)
  internal.opaqueLayout(rec, video)

  const transparentPreviewCanvas = document.createElement('canvas') as HTMLCanvasElement
  transparentPreviewCanvas.width = 1280
  transparentPreviewCanvas.height = 720

  const seed = (renderer as unknown as { seedVideoTilesFromPreview?: (canvas: HTMLCanvasElement, snapshotPreview?: (ctx: CanvasRenderingContext2D) => boolean) => number }).seedVideoTilesFromPreview
  assert.equal(typeof seed, 'function', 'BrowserMirror2Renderer must expose seedVideoTilesFromPreview')
  const seeded = seed!.call(renderer, transparentPreviewCanvas, ctx => {
    snapshotCalls++
    ctx.fillRect(0, 0, 1280, 720)
    return true
  })

  assert.equal(seeded, 1)
  assert.equal(snapshotCalls, 1, 'display.snapshot must be invoked once to composite VideoSink pixels')
  assert.equal(cropSources.length, 1)
  assert.notEqual(cropSources[0], transparentPreviewCanvas, 'crop must sample the composited VideoSink snapshot, not the bare transparent overlay canvas')
  assert.equal(internal.tileUrls.get('n20'), 'data:image/png;base64,VIDEO_SINK_FRAME_PIXELS')

  renderer.close()
  window.close()
})

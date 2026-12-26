// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import '../terminal-os/test-dom.js'
import assert from 'node:assert/strict'
import test from 'node:test'
import { withoutLayersFilter } from './browser-mirror2-region-layers.js'
import { isRegionOverlay, openMirror2RegionSurface } from './browser-mirror2-region-surface.js'

const rect = (x: number, y: number, width: number, height: number): DOMRect =>
  ({ x, y, left: x, top: y, right: x + width, bottom: y + height, width, height, toJSON: () => ({}) }) as DOMRect

function setupCoveredVideo(options: {
  readonly videoBox?: [number, number, number, number]
  readonly coverBox?: [number, number, number, number]
  readonly coverBg?: string
  readonly coverTransition?: string
  readonly coverInlineImportant?: boolean
  readonly mountCover?: boolean
} = {}) {
  const [vx, vy, vw, vh] = options.videoBox ?? [0, 0, 768, 500]
  const [cx, cy, cw, ch] = options.coverBox ?? [vx, vy, vw, vh]
  const host = document.createElement('div')
  document.body.append(host)

  const video = document.createElement('video')
  Object.defineProperty(video, 'readyState', { value: 4, configurable: true })
  video.getBoundingClientRect = () => rect(vx, vy, vw, vh)
  video.play = async () => {}
  video.pause = () => {}
  const animations: Array<{ keyframes: unknown; cancelled: boolean }> = []
  video.animate = ((keyframes: unknown) => {
    const entry = { keyframes, cancelled: false }
    animations.push(entry)
    return {
      effect: {},
      pause() {},
      cancel() { entry.cancelled = true },
    } as unknown as Animation
  }) as HTMLVideoElement['animate']
  host.append(video)

  let cover: HTMLDivElement | null = null
  const makeCover = () => {
    const el = document.createElement('div')
    el.style.position = 'absolute'
    el.style.zIndex = '2'
    if (options.coverInlineImportant) el.style.setProperty('background-color', options.coverBg ?? 'rgba(0, 0, 0, 0.5)', 'important')
    else el.style.backgroundColor = options.coverBg ?? 'rgba(0, 0, 0, 0.5)'
    if (options.coverTransition) {
      el.style.transition = options.coverTransition
      const [prop = 'all', dur = '0.3s'] = options.coverTransition.split(/\s+/)
      el.style.transitionProperty = prop
      el.style.transitionDuration = dur
    }
    const title = document.createElement('h1')
    title.textContent = 'Title over the video'
    el.append(title)
    el.getBoundingClientRect = () => rect(cx, cy, cw, ch)
    return el
  }
  if (options.mountCover !== false) {
    cover = makeCover()
    host.append(cover)
  }

  let hitTests = 0
  const origElementsFromPoint = (document as unknown as { elementsFromPoint?: unknown }).elementsFromPoint
  Object.defineProperty(document, 'elementsFromPoint', {
    configurable: true,
    value: (x: number, y: number) => {
      hitTests += 1
      const hits: Element[] = []
      if (cover && cover.isConnected && x >= cx && x <= cx + cw && y >= cy && y <= cy + ch) hits.push(cover)
      if (x >= vx && x <= vx + vw && y >= vy && y <= vy + vh) hits.push(video)
      return hits
    },
  })

  const CanvasProto = window.HTMLCanvasElement.prototype
  const origGetContext = CanvasProto.getContext
  const origCaptureStream = (CanvasProto as unknown as { captureStream?: unknown }).captureStream
  CanvasProto.getContext = (() => ({
    clearRect() {},
    drawImage() {},
    save() {},
    translate() {},
    restore() {},
  })) as unknown as HTMLCanvasElement['getContext']
  ;(CanvasProto as unknown as { captureStream: () => MediaStream }).captureStream = () => ({
    getTracks: () => [{ stop() {} }],
    getVideoTracks: () => [{ requestFrame() {}, stop() {} }],
  }) as unknown as MediaStream

  const source = document.createElement('canvas')
  source.width = vw
  source.height = vh

  const cleanup = () => {
    host.remove()
    document.documentElement.querySelectorAll('style[data-chariox-region-layers], style[data-chariox-region-backdrop]').forEach(node => node.remove())
    if (origElementsFromPoint === undefined) delete (document as unknown as { elementsFromPoint?: unknown }).elementsFromPoint
    else Object.defineProperty(document, 'elementsFromPoint', { configurable: true, value: origElementsFromPoint })
    CanvasProto.getContext = origGetContext
    if (origCaptureStream === undefined) delete (CanvasProto as unknown as { captureStream?: unknown }).captureStream
    else (CanvasProto as unknown as { captureStream?: unknown }).captureStream = origCaptureStream
  }

  return {
    host,
    video,
    cover,
    makeCover: () => { cover = makeCover(); host.append(cover); return cover },
    removeCover: () => { cover?.remove(); cover = null },
    source,
    animations,
    hitTests: () => hitTests,
    resetHitTests: () => { hitTests = 0 },
    cleanup,
  }
}

test('row 2226: exact-box translucent cover is cleared via background hole with zero filter or animation on video', async t => {
  const env = setupCoveredVideo()
  t.after(env.cleanup)
  const surface = await openMirror2RegionSurface(env.video, [768, 500], document, () => () => {})
  t.after(() => surface.close())

  surface.present(env.source, { x: 0, y: 0, width: 768, height: 500, scale: 1, layered: true })

  assert.equal(env.animations.length, 0, 'video must not attach a software CSS filter animation when cover background can be cleared')
  assert.ok(env.cover!.hasAttribute('data-chariox-layer-hole'), 'cover element must receive a layer-hole marker')
  const styleEl = document.documentElement.querySelector<HTMLStyleElement>('style[data-chariox-region-layers]')
  assert.ok(styleEl && isRegionOverlay(styleEl), 'layer-hole stylesheet must be registered as a viewer region overlay')
  assert.match(styleEl.textContent ?? '', /background-color:\s*transparent\s*!important/)
  assert.equal(window.getComputedStyle(env.cover!).backgroundColor, 'rgba(0, 0, 0, 0)')

  surface.close(false)
  assert.equal(env.cover!.hasAttribute('data-chariox-layer-hole'), false, 'closing surface restores cover background for still mode')
  assert.equal(window.getComputedStyle(env.cover!).backgroundColor, 'rgba(0, 0, 0, 0.5)')
})

test('row 2226: steady live video frames do not repeat elementsFromPoint hit-testing every 120 ms', async t => {
  const env = setupCoveredVideo()
  t.after(env.cleanup)
  const surface = await openMirror2RegionSurface(env.video, [768, 500], document, () => () => {})
  t.after(() => surface.close())

  const origNow = performance.now
  let fakeNow = 1000
  performance.now = () => fakeNow
  t.after(() => { performance.now = origNow })

  surface.present(env.source, { x: 0, y: 0, width: 768, height: 500, scale: 1, layered: true })
  const afterFirst = env.hitTests()
  assert.ok(afterFirst > 0 && afterFirst <= 5, `initial layer check should run one 5-point pass, got ${afterFirst}`)

  for (let i = 0; i < 20; i += 1) {
    fakeNow += 150
    surface.present(env.source, { x: 0, y: 0, width: 768, height: 500, scale: 1, layered: true })
  }
  assert.equal(env.hitTests(), afterFirst, 'steady frames without DOM/layout changes must not re-run elementsFromPoint')
})

test('row 2226: larger cover punches a 4-strip background cutout around the video and preserves hole on retiring mirror', async t => {
  const env = setupCoveredVideo({ videoBox: [100, 120, 400, 300], coverBox: [0, 0, 1000, 800] })
  t.after(env.cleanup)
  const surface = await openMirror2RegionSurface(env.video, [400, 300], document, () => () => {})

  surface.present(env.source, { x: 0, y: 0, width: 400, height: 300, scale: 1, layered: true })

  assert.equal(env.animations.length, 0, 'larger cover should also avoid CSS filter on video')
  assert.ok(env.cover!.hasAttribute('data-chariox-layer-hole'))
  const css = document.documentElement.querySelector<HTMLStyleElement>('style[data-chariox-region-layers]')?.textContent ?? ''
  assert.match(css, /background-color:\s*transparent\s*!important/)
  assert.match(css, /linear-gradient\(rgba\(0, 0, 0, 0\.5\), rgba\(0, 0, 0, 0\.5\)\)/)
  assert.match(css, /background-size:/)
  assert.match(css, /background-position:/)

  // Closing with preserveFrame=true (retiring mirror) keeps the hole intact.
  surface.close(true)
  assert.equal(env.cover!.hasAttribute('data-chariox-layer-hole'), true)
})

test('row 2226: fallback filter omits identity contrast(1) for dark scrims and triggers when cover transitions background-color', async t => {
  const env = setupCoveredVideo({ coverTransition: 'background-color 0.3s ease' })
  t.after(env.cleanup)

  assert.equal(withoutLayersFilter(env.video), 'brightness(2.00000)', 'black scrim must omit no-op contrast(1)')

  const surface = await openMirror2RegionSurface(env.video, [768, 500], document, () => () => {})
  t.after(() => surface.close())
  surface.present(env.source, { x: 0, y: 0, width: 768, height: 500, scale: 1, layered: true })

  assert.equal(env.cover!.hasAttribute('data-chariox-layer-hole'), false, 'cover with background-color transition falls back to video filter')
  assert.equal(env.animations.length, 1)
  const frames = env.animations[0]!.keyframes as Array<{ filter: string }>
  assert.equal(frames[0]!.filter, 'brightness(2.00000)')
})

test('row 2226: cover inserted or removed mid-playback updates hole cleanly via DOM observer', async t => {
  const env = setupCoveredVideo({ mountCover: false })
  t.after(env.cleanup)
  const surface = await openMirror2RegionSurface(env.video, [768, 500], document, () => () => {})
  t.after(() => surface.close())

  surface.present(env.source, { x: 0, y: 0, width: 768, height: 500, scale: 1, layered: true })
  assert.equal(env.animations.length, 0)

  const cover = env.makeCover()
  // Allow MutationObserver microtask + coalesced check to run.
  await new Promise(resolve => setTimeout(resolve, 25))
  surface.present(env.source, { x: 0, y: 0, width: 768, height: 500, scale: 1, layered: true })
  assert.equal(cover.hasAttribute('data-chariox-layer-hole'), true, 'cover added mid-playback gets holed')

  env.removeCover()
  await new Promise(resolve => setTimeout(resolve, 25))
  surface.present(env.source, { x: 0, y: 0, width: 768, height: 500, scale: 1, layered: true })
  const styleEl = document.documentElement.querySelector<HTMLStyleElement>('style[data-chariox-region-layers]')
  assert.equal((styleEl?.textContent ?? '').trim(), '', 'removed cover cleans up hole CSS rule')
})

test('row 2226: inline !important cover rolls back viewer stylesheet without observer re-check loop', async t => {
  const env = setupCoveredVideo({ coverInlineImportant: true })
  t.after(env.cleanup)
  const surface = await openMirror2RegionSurface(env.video, [768, 500], document, () => () => {})
  t.after(() => surface.close())

  surface.present(env.source, { x: 0, y: 0, width: 768, height: 500, scale: 1, layered: true })

  // syncLayersOver wrote a hole rule into style[data-chariox-region-layers], saw computed bg still opaque,
  // rolled it back by clearing style.textContent, and fell back cleanly to the single-term video filter.
  const styleEl = document.documentElement.querySelector<HTMLStyleElement>('style[data-chariox-region-layers]')
  assert.ok(styleEl, 'rollback path created viewer layer stylesheet')
  assert.equal((styleEl.textContent ?? '').trim(), '', 'rollback cleared viewer stylesheet text')
  assert.equal(env.cover!.hasAttribute('data-chariox-layer-hole'), false, 'failed stylesheet override must roll back hole attribute')
  assert.equal(env.animations.length, 1, 'falls back to video filter when inline !important blocks stylesheet hole')
  const frames = env.animations[0]!.keyframes as Array<{ filter: string }>
  assert.equal(frames[0]!.filter, 'brightness(2.00000)')

  // Steady playback after MutationObserver delivery of the rollback text mutations must not loop hit-tests.
  const hitsAfterRollback = env.hitTests()
  await new Promise(resolve => setTimeout(resolve, 80))
  surface.present(env.source, { x: 0, y: 0, width: 768, height: 500, scale: 1, layered: true })
  assert.equal(env.hitTests(), hitsAfterRollback, 'viewer stylesheet rollback must not trigger continuous MutationObserver hit-test loops')
})

test('row 2226: author data-* attribute toggle on an existing cover invalidates and updates hole cleanly', async t => {
  const env = setupCoveredVideo({ coverBg: 'rgba(0, 0, 0, 0)' })
  t.after(env.cleanup)
  const pageStyle = document.createElement('style')
  pageStyle.textContent = '[data-state="open"]{background-color:rgba(0,0,0,0.5)}'
  document.head.append(pageStyle)
  t.after(() => pageStyle.remove())

  const surface = await openMirror2RegionSurface(env.video, [768, 500], document, () => () => {})
  t.after(() => surface.close())

  // Start playback with cover transparent: no hole and no filter.
  env.cover!.style.backgroundColor = ''
  surface.present(env.source, { x: 0, y: 0, width: 768, height: 500, scale: 1, layered: true })
  assert.equal(env.cover!.hasAttribute('data-chariox-layer-hole'), false)
  assert.equal(env.animations.length, 0)

  // Toggle author styling attribute without changing geometry or layered flag.
  env.cover!.setAttribute('data-state', 'open')
  await new Promise(resolve => setTimeout(resolve, 40))
  assert.equal(env.cover!.hasAttribute('data-chariox-layer-hole'), true, 'data-state="open" must install cover hole without polling')
  assert.equal(env.animations.length, 0)

  // Close backdrop by toggling attribute back.
  env.cover!.setAttribute('data-state', 'closed')
  await new Promise(resolve => setTimeout(resolve, 40))
  assert.equal(env.cover!.hasAttribute('data-chariox-layer-hole'), false, 'data-state="closed" must remove cover hole')
})

test('row 2226: second video under a shared cover falls back to filter without clobbering the first video hole', async t => {
  const env = setupCoveredVideo({ videoBox: [0, 0, 300, 200], coverBox: [0, 0, 800, 600] })
  t.after(env.cleanup)
  const video2 = document.createElement('video')
  Object.defineProperty(video2, 'readyState', { value: 4, configurable: true })
  video2.getBoundingClientRect = () => rect(400, 0, 300, 200)
  video2.play = async () => {}
  video2.pause = () => {}
  const anims2: Array<{ keyframes: unknown; cancelled: boolean }> = []
  video2.animate = ((keyframes: unknown) => {
    const entry = { keyframes, cancelled: false }
    anims2.push(entry)
    return { effect: {}, pause() {}, cancel() { entry.cancelled = true } } as unknown as Animation
  }) as HTMLVideoElement['animate']
  env.host.append(video2)

  Object.defineProperty(document, 'elementsFromPoint', {
    configurable: true,
    value: (x: number, y: number) => {
      const hits: Element[] = [env.cover!]
      if (x >= 0 && x <= 300 && y >= 0 && y <= 200) hits.push(env.video)
      if (x >= 400 && x <= 700 && y >= 0 && y <= 200) hits.push(video2)
      return hits
    },
  })

  const src1 = document.createElement('canvas'); src1.width = 300; src1.height = 200
  const src2 = document.createElement('canvas'); src2.width = 300; src2.height = 200
  const s1 = await openMirror2RegionSurface(env.video, [300, 200], document, () => () => {})
  const s2 = await openMirror2RegionSurface(video2, [300, 200], document, () => () => {})
  t.after(() => { s1.close(); s2.close() })

  s1.present(src1, { x: 0, y: 0, width: 300, height: 200, scale: 1, layered: true })
  s2.present(src2, { x: 0, y: 0, width: 300, height: 200, scale: 1, layered: true })

  assert.equal(env.animations.length, 0, 'first video uses cover cutout with zero filter')
  assert.equal(env.cover!.hasAttribute('data-chariox-layer-hole'), true)
  assert.equal(anims2.length, 1, 'second video sharing the same cover falls back to filter instead of overwriting first hole')
  assert.equal((anims2[0]!.keyframes as Array<{ filter: string }>)[0]!.filter, 'brightness(2.00000)')

  s1.close(false)
  assert.equal(env.cover!.hasAttribute('data-chariox-layer-hole'), false, 'closing first video releases its cover hole cleanly')
})

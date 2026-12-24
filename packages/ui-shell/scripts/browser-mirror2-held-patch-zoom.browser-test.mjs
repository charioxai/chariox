// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: held region snapshots honor CSS html zoom, ancestor overflow clips,
// and scroll tracking (composited patches), and <video> with
// object-fit: scale-down promotes to a root patch so downscaled streams fill the element box.
import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  stdin: {
    contents: `
      export * from './packages/ui-shell/src/kernel/browser-mirror2-region-surface.ts'
      export * from './packages/ui-shell/src/kernel/browser-mirror2-region-composite.ts'
    `,
    resolveDir: src('../../..'),
    loader: 'ts',
  },
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Surf', write: false,
})

test('MP-08/MP-10 Row 1449: held patches track html zoom, clip, and scroll; scale-down video promotes', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHARIOX_BROWSER_TEST_CHROME || process.env.CHROMIUM_EXECUTABLE || '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 900, height: 700 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><iframe id="mirror" style="width:860px;height:660px;border:0"></iframe>' })
    : /^https:\/\/viewer\.invalid\/(decoder-worker|video-sink)\.mjs$/.test(route.request().url())
      ? readFile(src(`../../../apps/browser-display${new URL(route.request().url()).pathname}`)).then(body => route.fulfill({ contentType: 'text/javascript', body }))
      : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  // Case 1: Composited held snapshot under html { zoom: 1.5 } + ancestor overflow clip.
  const case1 = await page.evaluate(async () => {
    const mirror = document.getElementById('mirror')
    const doc = mirror.contentDocument
    doc.documentElement.style.cssText = 'zoom: 1.5;'
    doc.body.style.cssText = 'margin: 0; padding: 20px; height: 1200px;'
    doc.body.innerHTML = `
      <div style="height: 120px;"></div>
      <div id="clip" style="width: 100px; height: 60px; overflow: hidden; margin-left: 16px;">
        <canvas id="c" width="120" height="80" style="display: block; width: 120px; height: 80px;"></canvas>
      </div>
    `
    doc.defaultView.scrollTo(0, 90)
    const canvas = doc.getElementById('c')
    const targetRect = canvas.getBoundingClientRect()
    const size = Surf.compositedSize(canvas, [120, 80], document)
    const surface = await Surf.openMirror2RegionSurface(canvas, size, document, () => () => {}, undefined, true)
    const srcCanvas = document.createElement('canvas')
    srcCanvas.width = size[0]; srcCanvas.height = size[1]
    const ctx = srcCanvas.getContext('2d')
    ctx.fillStyle = '#0a84ff'; ctx.fillRect(0, 0, size[0], size[1])
    surface.present(srcCanvas, { x: 0, y: 0, width: size[0], height: size[1], scale: 1 }, {
      snapshot: c => { c.fillStyle = '#0a84ff'; c.fillRect(0, 0, size[0], size[1]); return true },
    })

    const live = doc.querySelector('[data-chariox-region-video]')
    const liveRect = live.getBoundingClientRect()
    const liveClip = live.style.getPropertyValue('clip-path')

    surface.close()
    const held = doc.querySelector('[data-chariox-region-held]')
    const heldRect = held?.getBoundingClientRect() ?? null
    const heldClip = held?.style.getPropertyValue('clip-path') ?? ''
    Surf.releasePatch(canvas)
    return {
      target: { x: targetRect.x, y: targetRect.y, w: targetRect.width, h: targetRect.height },
      live: { x: liveRect.x, y: liveRect.y, w: liveRect.width, h: liveRect.height, clip: liveClip },
      held: heldRect ? { x: heldRect.x, y: heldRect.y, w: heldRect.width, h: heldRect.height, clip: heldClip } : null,
    }
  })

  assert.ok(case1.held, 'composited close() should create a held snapshot')
  assert.ok(Math.abs(case1.live.w - case1.target.w) <= 1.5, `live width mismatch: ${JSON.stringify(case1)}`)
  assert.ok(Math.abs(case1.held.w - case1.target.w) <= 1.5, `held width should match zoomed target (${case1.target.w}), got ${case1.held.w}`)
  assert.ok(Math.abs(case1.held.h - case1.target.h) <= 1.5, `held height should match zoomed target (${case1.target.h}), got ${case1.held.h}`)
  assert.ok(Math.abs(case1.held.x - case1.target.x) <= 1.5, `held x should match zoomed target (${case1.target.x}), got ${case1.held.x}`)
  assert.ok(Math.abs(case1.held.y - case1.target.y) <= 1.5, `held y should match zoomed target (${case1.target.y}), got ${case1.held.y}`)
  assert.equal(case1.held.clip, case1.live.clip, `held clip-path should match live zoomed clip-path`)

  // Case 2: the first picture of a video in the page is already the cut-out part (a display's crop never changes), so it reopens as a
  // clipped one. Until then the video shows that part at its place: the parent clips it, the page's
  // text stays above it, it scrolls with the page, and no image lies on the page's root.
  const colorAt = async (x, y) => page.evaluate(async shot => {
    const image = new Image(); image.src = `data:image/png;base64,${shot}`; await image.decode()
    const c = document.createElement('canvas'); c.width = c.height = 1
    const context = c.getContext('2d'); context.drawImage(image, 0, 0)
    return [...context.getImageData(0, 0, 1, 1).data.slice(0, 3)]
  }, (await page.screenshot({ clip: { x, y, width: 1, height: 1 } })).toString('base64'))
  const near = (got, want, name) => assert.ok(got.every((v, i) => Math.abs(v - want[i]) <= 6), `${name}: ${got} for ${want}`)
  const green = [52, 199, 89], half = green.map(v => v / 2), below = [20, 20, 100], title = [255, 0, 0], ground = [255, 255, 255]
  const case2 = await page.evaluate(async () => {
    const mirror = document.getElementById('mirror'), doc = mirror.contentDocument
    mirror.style.cssText = 'position:absolute;left:0;top:0;width:860px;height:660px;border:0'
    doc.documentElement.style.cssText = ''
    doc.body.style.cssText = 'margin: 0; background: #fff'
    doc.body.innerHTML = `
      <div id="scroller" style="position: relative; width: 220px; height: 100px; overflow-y: auto; overflow-x: hidden; scrollbar-width: none">
        <video id="v" style="display: block; width: 200px; height: 120px;"></video>
        <div style="position: absolute; left: 0; top: 0; width: 200px; height: 120px; background: rgba(0,0,0,.5)"></div>
        <div style="position: absolute; left: 20px; top: 60px; width: 40px; height: 20px; background: #f00"></div>
        <div style="height: 400px;"></div>
      </div>
    `
    const video = doc.getElementById('v')
    // The screen's pixels: the page's green video under its half black layer.
    const picture = window.picture = () => { const c = document.createElement('canvas'); c.width = 200; c.height = 120; const x = c.getContext('2d'); x.fillStyle = 'rgb(26,100,45)'; x.fillRect(0, 0, 200, 120); x.fillStyle = 'rgb(20,20,100)'; x.fillRect(0, 80, 200, 40); return c }
    window.openVideo = async () => {
      const surface = await Surf.openMirror2RegionSurface(doc.getElementById('v'), [200, 120], document, () => () => {}, undefined, false)
      const failure = surface.failed.catch(error => error)
      const writer = surface.sinkFactory?.().getWriter(), writeFrame = writer && (image => { void writer.write(image).catch(() => {}) })
      return { surface, failure, show: async (g, frames, first = false, wait = 0) => { for (let i = 0; i < frames; i += 1) {
        const full = picture(), source = document.createElement('canvas'); source.width = g.width; source.height = g.height
        source.getContext('2d').drawImage(full, -g.x, -g.y)
        // The decode worker writes a picture to the video before the page hears of it.
        if (first) { writeFrame?.(new VideoFrame(source, { timestamp: 1 })); await new Promise(r => setTimeout(r, wait)) }
        surface.present(source, { ...g, scale: 1, layered: true }, { sequence: i + 1, stream: 1, ...(writeFrame ? { writeFrame } : {}) })
        await new Promise(r => setTimeout(r, 40))
      } } }
    }
    const first = await window.openVideo()
    window.clipped = { x: 0, y: 20, width: 200, height: 100 }
    await first.show(window.clipped, 1, true)
    await new Promise(r => setTimeout(r, 150))
    return { live: video.readyState, reopen: (await first.failure).localSurfaceReopen, held: doc.querySelectorAll('[data-chariox-region-held]').length }
  })
  assert.deepEqual(case2, { live: 4, reopen: true, held: 0 })
  const edge = async (name, top = half, bottom = below) => { near(await colorAt(100, 50), top, name); near(await colorAt(100, 77), top, `${name}: above the edge at row 80`); near(await colorAt(100, 83), bottom, `${name}: below it`) }
  await edge('the cut-out part stands at its place, its layer drawn once')
  near(await colorAt(30, 70), title, 'the title above the video stays above it')
  near(await colorAt(100, 110), ground, 'the parent clips it')
  await page.evaluate(async () => { document.getElementById('mirror').contentDocument.getElementById('scroller').scrollTop = 40 })
  near(await colorAt(30, 30), title, 'the title scrolls with the page')
  near(await colorAt(100, 90), ground, 'the picture scrolls with the page')
  const again = await page.evaluate(async () => {
    const doc = document.getElementById('mirror').contentDocument, video = doc.getElementById('v')
    doc.getElementById('scroller').scrollTop = 0
    const next = await window.openVideo()
    const before = { stands: video.readyState >= 2, filter: getComputedStyle(video).filter !== 'none' }
    await next.show(window.clipped, 45)
    window.next = next
    return { before, live: video.readyState, filter: getComputedStyle(video).filter !== 'none' }
  })
  assert.deepEqual(again, { before: { stands: true, filter: true }, live: 4, filter: true }, 'the new picture takes over, past the hold time too')
  await edge('the new picture')
  assert.equal(await page.evaluate(() => { window.next.surface.close(); return getComputedStyle(document.getElementById('mirror').contentDocument.getElementById('v')).filter }), 'none', 'the filter goes with the live video')
  const alone = await page.evaluate(async () => {
    const old = document.getElementById('mirror').contentDocument.getElementById('v'), video = old.cloneNode()
    old.replaceWith(video)
    const last = await window.openVideo()
    await last.show(window.clipped, 1, true, 100)
    const stands = video.srcObject !== null
    await new Promise(r => setTimeout(r, 1600))
    return { stands, gone: video.srcObject === null, filter: getComputedStyle(video).filter }
  })
  assert.deepEqual(alone, { stands: true, gone: true, filter: 'none' }, 'nobody reopened it: the picture goes after the hold time')

  // A real first picture: an encoded key frame that the decode worker writes to the video. The canvas stays empty then.
  const encoded = await page.evaluate(async () => {
    const { WorkerVideoDecoder } = await import('https://viewer.invalid/decoder-worker.mjs'), { VideoSink } = await import('https://viewer.invalid/video-sink.mjs')
    const old = document.getElementById('mirror').contentDocument.getElementById('v'), video = old.cloneNode()
    old.replaceWith(video)
    const g = window.clipped, { surface, failure } = await window.openVideo()
    const cut = document.createElement('canvas'); cut.width = g.width; cut.height = g.height
    cut.getContext('2d').drawImage(window.picture(), -g.x, -g.y)
    const packet = await new Promise((resolve, reject) => {
      const encoder = new VideoEncoder({ output: chunk => { const bytes = new Uint8Array(chunk.byteLength); chunk.copyTo(bytes); resolve(bytes) }, error: reject })
      encoder.configure({ codec: 'vp8', width: g.width, height: g.height, bitrate: 4_000_000 })
      const frame = new VideoFrame(cut, { timestamp: 0 }); encoder.encode(frame, { keyFrame: true }); frame.close(); void encoder.flush()
    })
    surface.canvas.width = g.width; surface.canvas.height = g.height
    const decoder = new WorkerVideoDecoder(), sink = new VideoSink(surface.canvas, () => {}, { sinkFactory: surface.sinkFactory })
    sink.setup(decoder)
    const result = await decoder.decode({ codec: 'vp8', key: true, sequence: 1, width: g.width, height: g.height, css_width: g.width, css_height: g.height }, packet, 0, true, true)
    const drawn = await sink.commit(result), pixel = surface.canvas.getContext('2d').getImageData(100, 30, 1, 1).data[3]
    surface.present(surface.canvas, { ...g, scale: 1, layered: true }, { sequence: 1, stream: 1, writtenAt: drawn.writtenAt, mediaTimestamp: drawn.mediaTimestamp })
    const reopen = (await failure).localSurfaceReopen
    const last = await decoder.lastSinkFrame(), seen = document.createElement('canvas').getContext('2d'); seen.drawImage(last, 0, 0); last.close()
    const at = y => [...seen.getImageData(100, y, 1, 1).data.slice(0, 3)]
    sink.close(); decoder.close()
    await new Promise(r => setTimeout(r, 100))
    return { sent: { image: result.image, pixel, reopen }, above: at(30), below: at(70) }
  })
  assert.deepEqual(encoded.sent, { image: null, pixel: 0, reopen: true }, 'the worker keeps its picture, the canvas is empty')
  // The encoder changes the colours a little: what the worker decoded is the measure.
  await edge('the picture that only the video has', encoded.above, encoded.below)

  // Without a picture nothing is held and no filter lies on the kernel's still behind the video.
  const empty = await page.evaluate(async () => {
    const old = document.getElementById('mirror').contentDocument.getElementById('v'), video = old.cloneNode()
    old.replaceWith(video)
    const { surface, failure } = await window.openVideo(), source = document.createElement('canvas')
    source.width = window.clipped.width; source.height = window.clipped.height
    surface.present(source, { ...window.clipped, scale: 1, layered: true }, { sequence: 1, stream: 1, writtenAt: performance.now() })
    return { reopen: (await failure).localSurfaceReopen, held: video.srcObject !== null, filter: getComputedStyle(video).filter }
  })
  assert.deepEqual(empty, { reopen: true, held: false, filter: 'none' })

  // Case 3: object-fit: scale-down promotes <video> to root patch, while object-fit: contain stays direct.
  const case3 = await page.evaluate(() => {
    const mirror = document.getElementById('mirror')
    const doc = mirror.contentDocument
    doc.documentElement.style.cssText = ''
    doc.body.style.cssText = 'margin: 0;'
    doc.body.innerHTML = `
      <video id="vScaleDown" style="display: block; width: 300px; height: 200px; object-fit: scale-down;"></video>
      <video id="vContain" style="display: block; width: 300px; height: 200px; object-fit: contain;"></video>
    `
    return {
      scaleDown: Surf.compositedSize(doc.getElementById('vScaleDown'), [300, 200], document) ?? null,
      contain: Surf.compositedSize(doc.getElementById('vContain'), [300, 200], document) ?? null,
    }
  })

  assert.deepEqual(case3.scaleDown, [300, 200], 'object-fit: scale-down <video> must promote to root patch')
  assert.equal(case3.contain, null, 'object-fit: contain <video> should stay direct')
})

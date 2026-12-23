// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: live video cut out of the screen already holds the see-through layer the page lays over it (anthropic.com, cnn.com).
// The mirrored layer above the video must not darken it a second time.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  stdin: {
    contents: "export * from './browser-mirror2-region-surface.ts'; export * from './browser-mirror2-region-slots.ts'",
    resolveDir: src('../src/kernel'), loader: 'ts',
  },
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'RegionSurface', write: false,
})
const layer = style => `<div style="position:absolute;inset:0;${style}"></div>`
const CASES = {
  dark: { over: layer('background:rgba(0,0,0,.5)'), mix: [0, 0.5] },
  light: { over: layer('background:rgba(255,255,255,.3)'), mix: [255, 0.3] },
  untouchable: { over: layer('background:rgba(0,0,0,.4);pointer-events:none'), mix: [0, 0.4] },
  window: { after: '<div style="position:fixed;inset:0;background:rgba(0,0,0,.6)"></div>', mix: [0, 0.6] },
  // The frame shows only the upper part of the video, and its layer is no higher than the frame.
  cropped: { over: layer('background:rgba(0,0,0,.5)'), mix: [0, 0.5], frame: 'height:120px;overflow:hidden' },
  // Placed by a shift, as a cover that slid in.
  shifted: { over: '<div style="position:absolute;left:0;top:-180px;width:320px;height:180px;transform:translateY(180px);background:rgba(0,0,0,.5)"></div>', mix: [0, 0.5] },
  faded: { over: layer('background:#000;opacity:.5'), mix: [0, 0.5] },
}

test('Row 1449: a live region cut from the screen shows a layer of the page once', async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome', headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const run = async (over, after, frame, layered, { frames = 12, lateLayer = '', box = 'height:180px' } = {}) => {
    const page = await browser.newPage({ viewport: { width: 500, height: 400 }, deviceScaleFactor: 1 })
    // A secure address: the live track exists only there.
    await page.route('**/*', route => route.fulfill({ contentType: 'text/html', body: `<!doctype html><body style="margin:0"><div style="position:relative;width:320px;${box}"><video style="position:absolute;inset:0;width:320px;height:180px"></video>${over}</div>${after}` }))
    await page.goto('https://viewer.invalid/')
    await page.addScriptTag({ content: bundle.outputFiles[0].text })
    const styles = await page.evaluate(async ({ frame, layered, frames, lateLayer }) => {
      const video = document.querySelector('video'), source = document.createElement('canvas')
      source.width = 320; source.height = 180
      const context = source.getContext('2d'); context.fillStyle = `rgb(${frame.join(',')})`; context.fillRect(0, 0, 320, 180)
      const surface = await RegionSurface.openMirror2RegionSurface(video, [320, 180], document, () => () => {}, undefined, false)
      window.surface = surface
      // The decode worker owns the track where the browser has one; here the test writes its frames.
      const writer = surface.sinkFactory?.().getWriter(), writeFrame = writer && (image => { void writer.write(image) })
      for (let i = 0; i < frames; i += 1) { surface.present(source, { x: 0, y: 0, width: 320, height: 180, scale: 1, ...(layered ? { layered: true } : {}) }, { sequence: i + 1, stream: 1, ...(writeFrame ? { writeFrame } : {}) }); await new Promise(r => setTimeout(r, 60)) }
      if (lateLayer) video.insertAdjacentHTML('afterend', lateLayer)
      if (frames < 12) await new Promise(r => setTimeout(r, 500))
      return { live: video.readyState, filter: video.style.filter }
    }, { frame, layered, frames, lateLayer })
    const at = await page.evaluate(async shot => { const image = new Image(); image.src = `data:image/png;base64,${shot}`; await image.decode(); const c = document.createElement('canvas'); c.width = 1; c.height = 1; const x = c.getContext('2d'); x.drawImage(image, -160, -90); return [...x.getImageData(0, 0, 1, 1).data].slice(0, 3) },
      (await page.screenshot({ clip: { x: 0, y: 0, width: 320, height: 180 } })).toString('base64'))
    const left = await page.evaluate(() => { window.surface.close(); return document.querySelector('video').style.filter })
    await page.close()
    return { at, left, ...styles }
  }
  const near = (got, want, name) => assert.ok(got.every((v, i) => Math.abs(v - want[i]) <= 5), `${name}: ${got} for ${want}`)
  for (const [name, { over = '', after = '', mix: [value, alpha], frame }] of Object.entries(CASES)) {
    // What the screen shows, and so what the kernel sends, is the video's colour already mixed with the layer.
    const seen = [136, 153, 170].map(v => Math.round(v * (1 - alpha) + value * alpha))
    const got = await run(over, after, seen, true, { box: frame })
    assert.equal(got.live, 4, `${name}: live`)
    near(got.at, seen, name)
    assert.equal(got.left, '', `${name}: the filter goes with the live video`)
  }
  await t.test('the last pictures are enough, also when the layer comes a moment after them', async () => {
    const seen = [68, 77, 85]
    near((await run(CASES.dark.over, '', seen, true, { frames: 3 })).at, seen, 'last pictures')
    near((await run('', '', seen, true, { frames: 3, lateLayer: CASES.dark.over })).at, seen, 'layer after them')
  })
  await t.test('below the first screen of a page whose body hides its overflow', async () => {
    const page = await browser.newPage({ viewport: { width: 500, height: 400 }, deviceScaleFactor: 1 })
    await page.route('**/*', route => route.fulfill({ contentType: 'text/html', body: `<!doctype html><style>html,body{height:100%;margin:0}body{overflow-x:hidden}</style><div style="height:1500px"></div><div style="position:relative;width:320px;height:180px"><video style="position:absolute;inset:0;width:320px;height:180px"></video>${CASES.dark.over}</div><div style="height:900px"></div>` }))
    await page.goto('https://viewer.invalid/')
    await page.addScriptTag({ content: bundle.outputFiles[0].text })
    const filter = await page.evaluate(async () => {
      window.scrollTo(0, 1400)
      const video = document.querySelector('video'), source = document.createElement('canvas'); source.width = 320; source.height = 180; source.getContext('2d').fillRect(0, 0, 320, 180)
      const surface = await RegionSurface.openMirror2RegionSurface(video, [320, 180], document, () => () => {}, undefined, false)
      const writer = surface.sinkFactory?.().getWriter(), writeFrame = writer && (image => { void writer.write(image) })
      for (let i = 0; i < 12; i += 1) { surface.present(source, { x: 0, y: 0, width: 320, height: 180, scale: 1, layered: true }, { sequence: i + 1, stream: 1, ...(writeFrame ? { writeFrame } : {}) }); await new Promise(done => setTimeout(done, 40)) }
      const filter = video.style.filter; surface.close(); return filter
    })
    assert.match(filter, /^brightness\(2\)/); await page.close()
  })
  for (const transition of ['', 'transition:all .3s', 'transition:opacity .4s,filter 1s .2s']) await t.test(`the filter does not make the video a patch: a change of the page keeps the same slot, a filter of the page does not (${transition || 'no transition'})`, async () => {
    const page = await browser.newPage({ viewport: { width: 500, height: 400 }, deviceScaleFactor: 1 })
    await page.route('**/*', route => route.fulfill({ contentType: 'text/html', body: `<!doctype html><style>body{margin:0}.grey video{filter:grayscale(1)}video{${transition}}</style><div id="main" style="position:relative;width:320px;height:180px"><video style="position:absolute;inset:0;width:320px;height:180px"></video>${CASES.dark.over}</div>` }))
    await page.goto('https://viewer.invalid/')
    await page.addScriptTag({ content: bundle.outputFiles[0].text })
    const got = await page.evaluate(async () => {
      const video = document.querySelector('video'), main = document.getElementById('main'), nodes = new Map([['n1', main], ['n2', video]])
      let latest = []
      const slots = new RegionSurface.Mirror2RegionSlots('sub', { owner: document, record: () => ({ id: 'n2', kind: 'tile', tag: 'video', size: [320, 180] }), node: id => nodes.get(id), id: node => node === video ? 'n2' : 'n1', bind: () => () => {} }, next => { latest = next })
      slots.add('n2')
      let sequence = 0
      const change = async (ops, reset = false) => { slots.apply({ wire: 2, document_id: 'd', sequence: ++sequence, reset, css_width: 500, css_height: 400, device_scale_factor: 1, scroll: [0, 0], focused: null, resources: [], tiles: [], ops }); await new Promise(done => setTimeout(done, 100)); return latest[0] }
      const first = await change([], true), surface = await first.open()
      const source = document.createElement('canvas'); source.width = 320; source.height = 180; source.getContext('2d').fillRect(0, 0, 320, 180)
      const writer = surface.sinkFactory?.().getWriter(), writeFrame = writer && (image => { void writer.write(image) })
      for (let i = 0; i < 12; i += 1) { surface.present(source, { x: 0, y: 0, width: 320, height: 180, scale: 1, layered: true }, { sequence: i + 1, stream: 1, ...(writeFrame ? { writeFrame } : {}) }); await new Promise(done => setTimeout(done, 40)) }
      const on = video.style.filter, atOnce = getComputedStyle(video).filter === on, same = await change([{ op: 'attr', id: 'n1', name: 'class', value: 'x' }]) === first, still = video.style.filter === on
      main.className = 'grey'
      const other = await change([{ op: 'attr', id: 'n1', name: 'class', value: 'grey' }]) !== first
      // The page writes the element's own style, with a filter: that one is the author's from now on.
      main.className = ''; video.style.filter = 'sepia(1)'
      surface.close()
      const author = video.style.filter
      video.style.filter = ''; const second = await RegionSurface.openMirror2RegionSurface(video, [320, 180], document, () => () => {}, undefined, false)
      const writer2 = second.sinkFactory?.().getWriter(), writeFrame2 = writer2 && (image => { void writer2.write(image) })
      for (let i = 0; i < 12; i += 1) { second.present(source, { x: 0, y: 0, width: 320, height: 180, scale: 1, layered: true }, { sequence: i + 1, stream: 1, ...(writeFrame2 ? { writeFrame: writeFrame2 } : {}) }); await new Promise(done => setTimeout(done, 40)) }
      const again = video.style.filter !== ''; second.close()
      return { on: on !== '', atOnce, same, still, other, author, again, left: video.style.filter, after: getComputedStyle(video).filter, transition: video.style.transition }
    })
    assert.deepEqual(got, { on: true, atOnce: true, same: true, still: true, other: true, author: 'sepia(1)', again: true, left: '', after: 'none', transition: '' }); await page.close()
  })
  await t.test('own pixels of the video, and layers that are not even, stay as they were', async () => {
    const own = await run(CASES.dark.over, '', [136, 153, 170], false)
    assert.equal(own.filter, ''); near(own.at, [68, 77, 85], 'own pixels')
    for (const style of ['background:linear-gradient(#000,transparent)', 'background:rgba(0,0,0,.5);inset:0 50% 0 0', 'background:rgba(200,0,0,.5)', 'background:rgba(0,0,0,.5);z-index:-1;pointer-events:none', ''])
      assert.equal((await run(layer(style), '', [68, 77, 85], true)).filter, '', style || 'no layer')
  })
})

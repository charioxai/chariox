// SPDX-License-Identifier: AGPL-3.0-only
// Row 1363: the hole through which a film below the page shows. The screen program leaves out exactly one colour, so the
// hole must be that colour to the last pixel, lie exactly over the video, cover what the page paints over its video (the
// film already shows it) and stay under what Chariox itself paints there.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import { inflateSync } from 'node:zlib'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  stdin: { contents: "export * from './browser-mirror2-region-surface.ts'\nexport { Mirror2RegionConsumer } from './browser-mirror2-regions.ts'\nexport { materialSurfaces } from '../terminal-os/material-surface-styles.ts'", resolveDir: src('../src/kernel'), loader: 'ts' },
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'RegionSurface', write: false,
})

/** The pixels of an 8 bit RGB or RGBA PNG, as Chromium's screenshots are. */
const pixels = png => {
  const width = png.readUInt32BE(16), height = png.readUInt32BE(20), step = png[25] === 6 ? 4 : 3, parts = []
  for (let at = 8; at < png.length;) { const length = png.readUInt32BE(at); if (png.toString('latin1', at + 4, at + 8) === 'IDAT') parts.push(png.subarray(at + 8, at + 8 + length)); at += length + 12 }
  const raw = inflateSync(Buffer.concat(parts)), row = width * step, out = Buffer.alloc(row * height)
  for (let y = 0; y < height; y += 1) for (let i = 0; i < row; i += 1) {
    const kind = raw[y * (row + 1)], a = i >= step ? out[y * row + i - step] : 0, b = y ? out[(y - 1) * row + i] : 0, c = y && i >= step ? out[(y - 1) * row + i - step] : 0
    const p = a + b - c, near = Math.abs(p - a) <= Math.abs(p - b) && Math.abs(p - a) <= Math.abs(p - c) ? a : Math.abs(p - b) <= Math.abs(p - c) ? b : c
    out[y * row + i] = raw[y * (row + 1) + 1 + i] + [0, a, b, (a + b) >> 1, near][kind]
  }
  return { width, height, at: (x, y) => out.subarray((y * width + x) * step, (y * width + x) * step + 3).join(',') }
}
const KEY = '2,1,2', PAGE = '255,255,255', MENU = '200,30,30'

// The mirror lies 40.4 points down the window; its video 12.3 points in. The page paints its own bar over the video.
const inner = `<!doctype html><style>html,body{margin:0;background:#fff;height:2000px}video{position:absolute;left:12.3px;top:60.2px;width:300px;height:168.7px;background:#0a0}
#bar{position:absolute;left:12.3px;top:200px;width:300px;height:29px;background:#00f;z-index:2147483647}#list{position:absolute;top:300px;height:60px;width:200px;overflow:auto}#list div{height:400px}</style>
<body><video id="v"></video><div id="bar"></div><div id="list"><div></div></div></body>`
const outer = `<!doctype html><meta name="viewport" content="width=device-width"><style>html,body{margin:0;background:#fff;overflow:hidden}iframe{position:absolute;left:0;top:40.4px;width:360px;height:600px;border:0;transform-origin:0 0}
#menu{position:absolute;left:100px;top:120px;width:80px;height:50px;background:rgb(${MENU});z-index:5;visibility:hidden}</style><body><iframe id="m"></iframe><div id="menu"></div></body>`

test('row 1363: the hole is one exact colour over the video, above the page and below Chariox', async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome', headless: true, args: ['--disable-dev-shm-usage', '--force-device-scale-factor=3', '--window-size=360,760', '--touch-events=enabled'] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: null })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/' ? route.fulfill({ contentType: 'text/html', body: outer }) : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  const read = () => page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done(window.hole.spot())))))
  const first = await page.evaluate(async html => {
    const frame = document.getElementById('m')
    await new Promise(done => { frame.onload = done; frame.srcdoc = html })
    const element = frame.contentDocument.getElementById('v'), picture = document.createElement('canvas')
    picture.width = 300; picture.height = 168; picture.getContext('2d').fillRect(0, 0, 300, 168)
    window.element = element; window.inner = frame.contentWindow
    window.surface = await RegionSurface.openMirror2RegionSurface(element, [300, 168.7], document, () => () => {})
    window.hole = window.surface.hole
    const before = window.hole.spot()
    window.surface.present(picture, { x: 0, y: 0, width: 300, height: 168, scale: 1 }, { sequence: 1, stream: 1 })
    window.heard = { moved: 0, scrolls: 0 }
    window.unwatch = window.hole.watch(() => { window.heard.moved += 1 }, () => { window.heard.scrolls += 1 })
    return before ?? null
  }, inner)
  assert.equal(first, null, 'no picture yet, no place')

  const spot = await read(), [left, top, width, height] = spot.place
  assert.deepEqual(spot.view, await page.evaluate(() => [innerWidth, innerHeight]))
  for (const [got, want] of [[left, 12.3], [top, 100.6], [width, 300], [height, 168]]) assert.ok(Math.abs(got - want) < 0.05, `${got} is not ${want}`)

  const shot = async () => { await read(); return pixels(await page.screenshot()) }
  await page.evaluate(() => { window.hole.open(); document.getElementById('menu').style.visibility = 'visible' })
  let glass = await shot(), key = 0, menu = 0
  const edge = { left: Infinity, top: Infinity, right: 0, bottom: 0 }
  for (let y = 0; y < glass.height; y += 1) for (let x = 0; x < glass.width; x += 1) if (glass.at(x, y) === KEY) { key += 1; edge.left = Math.min(edge.left, x); edge.top = Math.min(edge.top, y); edge.right = Math.max(edge.right, x + 1); edge.bottom = Math.max(edge.bottom, y + 1) }
  for (let y = 120 * 3; y < 170 * 3; y += 1) for (let x = 300; x < 540; x += 1) menu += glass.at(x, y) === MENU ? 1 : 0
  assert.equal(menu, 240 * 150, 'a menu of Chariox lies whole above the hole')
  assert.equal(key, (edge.right - edge.left) * (edge.bottom - edge.top) - menu, 'every other pixel of the hole has the exact colour, the page\'s bar over its video included')
  assert.ok(edge.left >= left * 3 - 0.01 && edge.left < left * 3 + 1 && edge.top >= top * 3 - 0.01 && edge.top < top * 3 + 1, JSON.stringify(edge))
  assert.ok(edge.right <= (left + width) * 3 + 0.01 && edge.right > (left + width) * 3 - 1 && edge.bottom <= (top + height) * 3 + 0.01 && edge.bottom > (top + height) * 3 - 1, JSON.stringify(edge))
  assert.equal(glass.at(10, 10), PAGE)
  await page.evaluate(() => { document.getElementById('menu').style.visibility = '' })

  // What a person does, and what only changes the page beside the video.
  const heard = async act => { await page.evaluate(() => { window.heard.moved = window.heard.scrolls = 0 }); await page.evaluate(act); await read(); return page.evaluate(() => ({ ...window.heard })) }
  assert.equal((await heard(() => window.inner.document.getElementById('list').scrollTo(0, 50))).scrolls, 0, 'a list beside the video rolls on')
  assert.ok((await heard(() => window.inner.scrollTo(0, 20))).scrolls > 0)
  assert.ok((await heard(() => window.element.dispatchEvent(new window.inner.Event('touchmove', { bubbles: true })))).scrolls > 0)
  assert.ok((await heard(() => document.body.dispatchEvent(new Event('touchmove', { bubbles: true })))).scrolls > 0)
  await page.evaluate(() => { document.getElementById('m').style.top = '80.4px' })
  assert.ok(Math.abs((await read()).place[1] - (80.4 + 60.2 - 20)) < 0.05, 'the place follows the page')
  await page.evaluate(() => { window.inner.scrollTo(0, 1000) })
  assert.equal(await read() ?? null, null, 'off the screen there is no place')
  await page.evaluate(() => { window.inner.scrollTo(0, 0); document.getElementById('m').style.transform = 'scale(.5)' })
  const small = await read()
  for (const [got, want] of small.place.map((value, index) => [value, [6.15, 110.5, 150, 84][index]])) assert.ok(Math.abs(got - want) < 0.05, `${got} is not ${want}`)

  await page.evaluate(() => { document.getElementById('m').style.transform = '' })
  assert.equal(await page.evaluate(async () => { const at = performance.now(); await window.hole.painted(); return performance.now() - at < 400 }), true, 'never waits for a picture that does not come')
  // A busy phone needs far longer for three frames, and the last of them is on the glass later still: the film stays until then.
  const slow = await page.evaluate(async () => {
    const real = window.requestAnimationFrame, closing = async () => { window.hole.open(); const at = performance.now(); await window.hole.close(); return performance.now() - at }
    window.requestAnimationFrame = call => setTimeout(() => call(performance.now()), 100)
    const busy = await closing()
    window.requestAnimationFrame = () => 0
    const none = await closing()
    window.requestAnimationFrame = real
    return { busy, none }
  })
  assert.ok(slow.busy >= 490, `three frames of 100 ms and the way to the glass, not ${slow.busy} ms`)
  assert.ok(slow.none < 3000, 'a window that puts no frame together does not hold the film for good')
  await page.evaluate(() => { window.hole.open(); window.surface.close() })
  glass = await shot()
  for (let y = 0; y < glass.height; y += 7) for (let x = 0; x < glass.width; x += 7) assert.notEqual(glass.at(x, y), KEY, 'a closed region leaves no hole')
  assert.equal(await page.evaluate(() => window.inner.document.querySelectorAll('div[data-chariox-region-video]').length), 0)
})

test('row 1363: a running video of the page goes below it, and a scroll brings the page\'s own pictures back', async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome', headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 360, height: 760 }, hasTouch: true })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/' ? route.fulfill({ contentType: 'text/html', body: outer }) : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  const result = await page.evaluate(async html => {
    const frame = document.getElementById('m'), log = [], sleep = ms => new Promise(done => setTimeout(done, ms))
    await new Promise(done => { frame.onload = done; frame.srcdoc = html })
    const element = frame.contentDocument.getElementById('v'), holes = () => frame.contentDocument.querySelectorAll('div[data-chariox-region-video]').length
    const slot = video => ({ mirror_subscription_id: 'm', region_id: 'r', document_id: 'd', sequence: 1, size: [300, 168], device_scale_factor: 1, video, open: signal => RegionSurface.openMirror2RegionSurface(element, [300, 168], document, () => () => {}, signal) })
    const region = { source_kind: 'region', binding_id: 'b', generation: 1, document_id: 'd', sequence: 1, device_scale_factor: 1, css_width: 300, css_height: 168, region_offset: { x: 0, y: 0 } }
    let film = false, running = true, rests = false, failures = [], moving = []
    // Frames of the window since the hole left it: a film that goes before the second leaves a dark hole on the screen.
    let bare = 0; const letGo = [], tick = () => { bare = holes() ? 0 : bare + 1; requestAnimationFrame(tick) }; tick()
    const start = video => new RegionSurface.Mirror2RegionConsumer({ tab_id: 't', generation: 1 }, async (_binding, canvas, presented) => {
      canvas.width = 300; canvas.height = 168
      const context = canvas.getContext('2d'); let n = 0
      const clock = setInterval(() => { if (!running || rests) return; context.fillStyle = `rgb(0,${100 + n++ % 100},0)`; context.fillRect(0, 0, 300, 168); presented(region) }, 16)
      return { region, input: async () => {}, next: () => sleep(50), close: async () => { clearInterval(clock); if (film) letGo.push(bare); film = false },
        film: async spot => { log.push(spot ? ['film', ...spot.place.map(Math.round), ...spot.view] : ['pictures', holes()]); if (spot) { film = rests = true; return { film, pictures: 60 } } if (rests) { rests = false; return { film: true } } letGo.push(bare); film = false; return { film } } }
    }, error => failures.push(String(error)), value => moving.push(value))
    const consumer = start(true), one = slot(true)
    const opened = async on => { for (let i = 0; i < 300; i += 1) { if ((holes() === 1) === on) return i * 10; await sleep(10) } return -1 }
    consumer.update([one]); const first = await opened(true); await sleep(300)
    const before = log.length; frame.contentWindow.scrollTo(0, 30)
    const closed = await opened(false); await sleep(400); const scrolled = log.slice(before), filmGone = !film
    const again = await opened(true)
    await consumer.close(); const after = holes(); rests = false; film = false
    // A canvas or an advert is no video: it keeps its own pictures.
    const count = log.length, other = start(false); other.update([slot(false)]); await sleep(1500); const asked = log.length - count; await other.close()
    return { first, closed, again, letGo, scrolled, filmGone, after, asked, log: log[0], failures, moving }
  }, inner)
  assert.deepEqual(result.failures, [])
  assert.ok(result.first >= 0 && result.closed >= 0 && result.again >= 0, JSON.stringify(result))
  assert.deepEqual(result.log, ['film', 12, 101, 300, 168, 360, 760])
  assert.deepEqual(result.scrolled, [['pictures', 1], ['pictures', 0]], 'the hole is still open at the first request and closed at the second')
  assert.equal(result.filmGone, true)
  assert.ok(result.letGo.length === 2 && result.letGo.every(frames => frames >= 2), `at the scroll and at the end the film stays until the page without its hole was shown: ${result.letGo}`)
  assert.equal(result.after, 0); assert.equal(result.asked, 0)
  assert.equal(result.moving[0], true)
})

test('row 1363: a menu leaves no dark edge in the hole, and whatever covers the video ends its film', async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome', headless: true, args: ['--disable-dev-shm-usage', '--force-device-scale-factor=2.5', '--window-size=360,760'] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: null })
  // The shell's own rules, with a soft shadow as its looks have one. A see-through switch lies over the page's edge all the time.
  const shell = `<!doctype html><meta name="viewport" content="width=device-width"><style>html,body{margin:0;background:#fff}iframe{position:absolute;left:0;top:40.4px;width:360px;height:600px;border:0}
.shell{--lens:rgb(${MENU});--lift:0 12px 48px rgba(29,25,22,.18);--frost:none}[role=menu]{position:absolute;left:20px;top:110px;width:160px;height:120px}#edge{position:absolute;right:0;top:90px;width:16px;height:300px}.shade{position:absolute;inset:0;background:rgba(0,0,0,.3)}</style>
<body><div class="terminal-os" data-look="opal"><div class="shell"><iframe id="m"></iframe><div id="edge"></div></div></div></body>`
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/' ? route.fulfill({ contentType: 'text/html', body: shell }) : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(async html => {
    const style = document.createElement('style'); style.textContent = RegionSurface.materialSurfaces; document.head.append(style)
    const frame = document.getElementById('m')
    await new Promise(done => { frame.onload = done; frame.srcdoc = html })
    const element = frame.contentDocument.getElementById('v'), picture = document.createElement('canvas')
    picture.width = 300; picture.height = 168; picture.getContext('2d').fillRect(0, 0, 300, 168)
    window.surface = await RegionSurface.openMirror2RegionSurface(element, [300, 168.7], document, () => () => {})
    window.surface.present(picture, { x: 0, y: 0, width: 300, height: 168, scale: 1 }, { sequence: 1, stream: 1 })
    window.hole = window.surface.hole; window.moved = 0
    window.hole.watch(() => { window.moved += 1 }, () => {})
    window.cover = (attributes) => { document.getElementById('cover')?.remove(); if (!attributes) return; const node = Object.assign(document.createElement('div'), { id: 'cover' }, attributes); if (!attributes.className) node.setAttribute('role', 'menu'); document.querySelector('.shell').append(node) }
  }, inner)
  const settled = () => page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done({ spot: window.hole.spot() ?? null, moved: window.moved })))))
  const count = async () => {
    await settled()
    const glass = pixels(await page.screenshot()), found = { key: 0, menu: 0, other: 0 }
    // The hole by its place, a pixel inwards: 12.3 and 100.6 points in, 300 by 168 points.
    for (let y = 253; y < 670; y += 1) for (let x = 32; x < 779; x += 1) { const is = glass.at(x, y); found[is === KEY ? 'key' : is === MENU ? 'menu' : 'other'] += 1 }
    return found
  }
  const { spot } = await settled()
  assert.ok(spot, 'a see-through switch at the edge covers nothing')
  await page.evaluate(() => window.hole.open())
  const open = await count()
  assert.equal(open.other, 0, JSON.stringify(open))
  await page.evaluate(() => window.cover({}))
  const beside = await count()
  assert.ok(beside.menu > 50_000, JSON.stringify(beside))
  assert.ok(beside.other < 400, `beside the menu's own rounded corners and edge every pixel keeps the hole's colour: ${JSON.stringify(beside)}`)
  assert.equal((await settled()).spot, null, 'under a menu there is no place for a film')
  await page.evaluate(() => { window.moved = 0; window.cover({ className: 'shade' }) })
  assert.equal((await settled()).spot, null, 'nor under the shade behind a dialog')
  await page.evaluate(() => { window.moved = 0 }); await page.mouse.click(5, 5)
  assert.ok((await settled()).moved > 0, 'a press is looked into at once')
  await page.evaluate(() => { window.cover(); return window.hole.close() })
  assert.ok((await settled()).spot, 'uncovered it may have a film again')
  await page.evaluate(() => window.cover({}))
  assert.notEqual(await page.evaluate(() => getComputedStyle(document.getElementById('cover')).boxShadow), 'none', 'without a film the menu has its shadow')
})

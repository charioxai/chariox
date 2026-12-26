// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2298: a phone still preview holds a film at its current frame without running a 60 Hz redraw loop.
// A film inside another site's frame lies in a document of its own, whose CSP must allow the held data:
// poster while continuing to block every network fetch.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  stdin: {
    contents: `export { openMirror2RegionSurface } from './kernel/browser-mirror2-region-surface.ts'; export { windowPreview } from './terminal-os/window-preview.ts'`,
    resolveDir: src('../src'), loader: 'ts',
  },
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Shell', write: false,
})

test('row 2298: still windowPreview holds a framed film poster with zero network requests and zero frame sync', async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 400 }, deviceScaleFactor: 1 })
  const asked = []
  await page.route('**/*', route => {
    if (route.request().url() === 'https://viewer.invalid/') return route.fulfill({ contentType: 'text/html', body: `<!doctype html><style>body{margin:0}</style>
      <div id="source" style="position:absolute;left:0;top:0;width:320px;height:180px"><iframe id="mirror" sandbox="allow-same-origin" style="width:320px;height:180px;border:0"></iframe></div>
      <div id="list" style="position:absolute;left:400px;top:0;width:320px;height:180px"></div>` })
    asked.push(route.request().url())
    return route.abort()
  })
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  const copy = await page.evaluate(async () => {
    const doc = document.getElementById('mirror').contentDocument
    doc.body.style.margin = '0'
    const frame = doc.body.appendChild(doc.createElement('iframe'))
    frame.style.cssText = 'display:block;width:320px;height:180px;border:0'
    await Shell.openMirror2RegionSurface(frame, [320, 180], document, () => () => {})
    const film = document.createElement('canvas'); film.width = 320; film.height = 180
    const paint = film.getContext('2d'), video = frame.contentDocument.querySelector('video')
    video.srcObject = film.captureStream(30)
    const drawing = setInterval(() => { paint.fillStyle = 'rgb(220,20,20)'; paint.fillRect(0, 0, 320, 180) }, 30)
    video.play().catch(() => {})
    await new Promise(shown => video.requestVideoFrameCallback(shown))
    const preview = Shell.windowPreview(document.getElementById('source'), document.getElementById('list'), { still: true })
    clearInterval(drawing)
    const inner = document.querySelector('#list iframe').contentDocument.querySelector('iframe').contentDocument
    const held = inner.querySelector('video')
    const foreign = inner.body.appendChild(inner.createElement('img')); foreign.style.display = 'none'; foreign.src = 'https://elsewhere.invalid/a.png'
    await new Promise(done => setTimeout(done, 300))
    return { live: Boolean(held.srcObject), poster: held.poster.slice(0, 11), needsFrameSync: preview.needsFrameSync() }
  })
  assert.deepEqual(copy, { live: false, poster: 'data:image/', needsFrameSync: false })
  const picture = (await page.screenshot({ clip: { x: 400, y: 0, width: 320, height: 180 } })).toString('base64')
  const [red, green, blue] = await page.evaluate(async picture => {
    const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${picture}`)).blob())
    const context = new OffscreenCanvas(320, 180).getContext('2d'); context.drawImage(image, 0, 0)
    return [...context.getImageData(160, 90, 1, 1).data]
  }, picture)
  assert.ok(red > 180 && green < 70 && blue < 70, `the film's frame shows in the preview, not ${red},${green},${blue}`)
  assert.deepEqual(asked, [], 'nothing was asked of the network')
})

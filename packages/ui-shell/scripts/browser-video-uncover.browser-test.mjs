// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1448: at the switch from the page copy to the video, three layers change places. Once the new page is on the front canvas,
// no screen update may show the page copy again: it still holds the page from before.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  stdin: { contents: `export { VideoSink } from ${JSON.stringify(src('../../../apps/browser-display/video-sink.mjs'))}; export { uncoverVideo } from ${JSON.stringify(src('../src/kernel-browser/video-uncover.ts'))}`, resolveDir: src('.') },
  bundle: true, format: 'iife', globalName: 'Layers', write: false,
})

test('row 1448 after the new page is on the front canvas, the page copy is never on top again', { timeout: 30_000 }, async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 400, height: 300 } })
  // As the viewer builds it: the page copy's frame has layer 1, the canvas follows it. Hit tests must see every layer.
  await page.setContent(`<!doctype html><style>body{margin:0}#pane{position:relative;width:400px;height:300px}#pane *{pointer-events:auto!important}
    #copy{position:absolute;inset:0}#copy iframe{position:relative;z-index:1;width:400px;height:300px;border:0;background:white}#screen{position:absolute;left:0;top:0;width:400px;height:300px}#screen[hidden]{display:none}</style>
    <div id="pane"><div id="copy"><iframe></iframe></div><canvas id="screen" hidden></canvas></div>`)
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  for (const order of ['front canvas first', 'nobody pressed']) {
    const { seen, gone, left } = await page.evaluate(async order => {
      const copy = document.querySelector('#copy'), screen = document.querySelector('#screen')
      const frame = () => new Promise(resolve => requestAnimationFrame(resolve))
      const sink = new Layers.VideoSink(screen, () => {}, { direct: true, offscreen: true })
      sink.setup({ setCanvas() {}, setFront() {}, showFront() {} })
      const name = element => element === sink.front ? 'front' : copy.contains(element) ? 'copy' : element?.localName === 'canvas' ? 'video' : 'nothing'
      const through = element => { for (let e = element; e; e = e.parentElement) if (getComputedStyle(e).opacity === '0') return e !== screen; return false }
      // The page copy takes no input once the video is shown (inert), and a hit test leaves such an element out: only what is drawn counts here.
      const top = () => { const inert = copy.inert; copy.inert = false; const drawn = document.elementsFromPoint(200, 150).find(element => !through(element)); copy.inert = inert; return name(drawn) }
      const seen = [top()]
      if (order === 'front canvas first') sink.armFront()
      await frame(); seen.push(top())
      Layers.uncoverVideo(screen, copy)
      let gone = -1, left = -1
      for (let i = 0; i < 12; i++) { await frame(); seen.push(top()); if (gone < 0 && copy.style.opacity === '0') gone = i; if (left < 0 && sink.front.hidden) left = i }
      sink.close(); screen.hidden = true; copy.style.opacity = ''; copy.inert = false
      return { seen, gone, left }
    }, order)
    const after = seen.slice(1)
    if (order === 'front canvas first') {
      assert.equal(after[0], 'front', seen.join(' '))
      assert.ok(!after.includes('copy'), `the page from before came back: ${seen.join(' ')}`)
      assert.equal(after.at(-1), 'video', seen.join(' '))
      assert.ok(gone >= 0 && left > gone, `its worker empties the front canvas on its own time, so the copy goes first: copy ${gone}, front ${left}`)
    } else {
      assert.equal(after[0], 'copy', 'without a press nothing lies over the page')
      const video = after.indexOf('video')
      assert.ok(video > 1, `the page copy covers the video canvas until that has its new picture: ${seen.join(' ')}`)
      assert.ok(after.slice(video).every(layer => layer === 'video'), seen.join(' '))
    }
  }
})

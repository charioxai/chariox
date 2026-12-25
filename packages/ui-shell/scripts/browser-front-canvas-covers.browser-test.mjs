// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1448: the canvas for the first video picture lies over the page copy. Whatever the Browser itself lays over a page
// (scroll bars, menus, dialogs, pointers, notices, another Tab) must stay above it in every screen update of the switch.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  stdin: { contents: `export { VideoSink } from ${JSON.stringify(src('../../../apps/browser-display/video-sink.mjs'))}; export { uncoverVideo } from ${JSON.stringify(src('../src/kernel-browser/video-uncover.ts'))}; export { screenshotStyles } from ${JSON.stringify(src('../src/styles/screenshot.ts'))}; export { layers } from ${JSON.stringify(src('../../terminal-os-model/src/tokens/registry.ts'))}`, resolveDir: src('.') },
  bundle: true, format: 'iife', globalName: 'Layers', write: false,
})

// Each entry: where the product mounts the layer (BrowserPageSurface.tsx, mirror-scroll-thumbs.ts, modal.tsx, ChromePopups.tsx, BrowserDialog.tsx).
const over = [
  ['scroll bars of the page copy', '#inputs', '<div class="kernel-browser-scroll-thumbs" style="inset:0"></div>'],
  ['pointer of an agent', '#surface', '<div class="kernel-browser-page-pointer"><div class="kernel-browser-agent-pointer" style="left:0;top:0;width:400px;height:300px"></div></div>'],
  ['recovery line', '#surface', '<p class="kernel-browser-recovery" style="left:0;top:0;width:400px;height:300px"></p>'],
  ['menu of the page', '#pane', '<div class="kernel-browser-popup" data-painted style="left:0;top:0;width:400px;height:300px"></div>'],
  ['loading line of the next Tab', '#pane', '<div class="kernel-browser-tab-loading"></div>'],
  ['notice', '#pane', '<p class="kernel-browser-notice" style="left:0;top:0;width:400px;height:300px"></p>'],
  ['dialog', '#pane', '<div class="kernel-browser-dialog-layer"></div>'],
  ['the Tab in front, when this one lies behind', '#pane', '<div class="kernel-browser-layer" data-front-tab></div>'],
]

test('row 1448 the canvas for the first video picture covers the page copy and nothing else', { timeout: 60_000 }, async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 400, height: 300 } })
  await page.setContent('<!doctype html><style>body{margin:0}</style>')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  const results = await page.evaluate(async over => {
    const style = document.head.appendChild(document.createElement('style'))
    // Hit tests must see every layer, also those that take no input; the page fills the pane.
    const zLayers = `:root{${Object.entries(Layers.layers).map(([name, value]) => `--${name}:${value}`).join(';')}}`
    style.textContent = `${zLayers}${Layers.screenshotStyles}.kernel-browser-page{width:400px;height:300px}.kernel-browser-page *{pointer-events:auto!important}`
    const frame = () => new Promise(resolve => requestAnimationFrame(resolve)), results = []
    for (const [what, where, html] of over) {
      const root = document.body.appendChild(document.createElement('div')); root.className = 'terminal-os'
      root.innerHTML = `<div class="kernel-browser-page" id="pane"><div class="kernel-browser-layer" id="tab"><div class="kernel-browser-page-surface" id="surface"><div class="kernel-browser-page-inputs" id="inputs">
        <div class="kernel-browser-mirror" style="inset:0"><iframe style="position:relative;z-index:1;width:400px;height:300px;border:0;background:white"></iframe></div>
        <canvas class="kernel-browser-screen" style="position:absolute;left:0;top:0;width:400px;height:300px" hidden></canvas></div></div></div></div>`
      root.querySelector(where).insertAdjacentHTML('beforeend', html)
      const copy = root.querySelector('.kernel-browser-mirror'), screen = root.querySelector('canvas'), layer = root.querySelector(where).lastElementChild
      if (layer.hasAttribute('data-front-tab')) root.querySelector('#tab').setAttribute('data-background', '')
      const sink = new Layers.VideoSink(screen, () => {}, { direct: true, offscreen: true })
      sink.setup({ setCanvas() {}, setFront() {}, showFront() {} })
      const name = element => element === sink.front ? 'front' : layer.contains(element) ? 'layer' : copy.contains(element) ? 'copy' : element === screen ? 'video' : 'nothing'
      const order = () => { const inert = copy.inert; copy.inert = false; const all = document.elementsFromPoint(200, 150).map(name); copy.inert = inert; return all }
      const seen = [order()]
      sink.armFront(); await frame(); seen.push(order())
      Layers.uncoverVideo(screen, copy)
      for (let i = 0; i < 12; i++) { await frame(); seen.push(order()) }
      results.push({ what, seen: seen.map(all => all[0]), under: seen.some(all => all.includes('front')) })
      sink.close(); root.remove()
    }
    return results
  }, over)
  for (const { what, seen, under } of results) {
    assert.ok(seen.every(layer => layer === 'layer'), `${what}: ${seen.join(' ')}`)
    // A Tab that lies behind is invisible as a whole; everywhere else the canvas must really have been there, or this test shows nothing.
    assert.equal(under, !what.startsWith('the Tab in front'), `${what}: the canvas was ${under ? '' : 'not '}in the pane`)
  }
})

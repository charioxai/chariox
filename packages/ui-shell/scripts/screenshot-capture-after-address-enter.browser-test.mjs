// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Region capture shortcut after pressing Enter in the browser address line:
// must open the capture overlay even when focus moves straight into a rewritten
// mirrored iframe (document.open) or remains in the Chrome band input sink.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const pw = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const chromium = pw.chromium ?? pw.default?.chromium
const src = relative => fileURLToPath(new URL(relative, import.meta.url))

const bundle = await build({
  stdin: {
    contents: `
      import { mountScreenshotCapture } from ${JSON.stringify(src('../src/screenshot/overlay.ts'))}
      import { writeDocumentMode } from ${JSON.stringify(src('../src/kernel/browser-mirror2-navigation.ts'))}
      import { BrowserMirror2Renderer } from ${JSON.stringify(src('../src/kernel/browser-mirror2.ts'))}
      import { bindBrowserCanvasInput } from ${JSON.stringify(src('../src/kernel-browser/canvas-text-input.ts'))}
      window.CaptureAfterEnter = { mountScreenshotCapture, writeDocumentMode, BrowserMirror2Renderer, bindBrowserCanvasInput }
    `,
    resolveDir: src('..'),
    loader: 'ts',
  },
  bundle: true,
  format: 'iife',
  define: { 'import.meta.url': '"https://viewer.invalid/bundle.js"' },
  write: false,
})

test('region capture shortcut opens immediately after Enter in the address line across mirror document.open, srcdoc navigation, and Chrome band focus', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><body><input id="address" /><div id="host" tabindex="-1"></div><canvas id="band" tabindex="0" width="400" height="40"></canvas></body>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  // Mount screenshot capture and a real BrowserMirror2Renderer inside #host.
  await page.evaluate(async () => {
    const { mountScreenshotCapture, BrowserMirror2Renderer, bindBrowserCanvasInput, writeDocumentMode } = window.CaptureAfterEnter
    window.__sentBandInputs = []
    window.__unmountCapture = mountScreenshotCapture({
      client: () => null,
      attachmentId: () => null,
      binding: () => 'room-1',
      attach: async () => true,
      report: () => {},
    })
    const host = document.getElementById('host')
    const renderer = new BrowserMirror2Renderer(host, async () => ({}))
    await renderer.ready()
    window.__renderer = renderer
    window.__writeDocumentMode = writeDocumentMode
    const band = document.getElementById('band')
    window.__unbindBand = bindBrowserCanvasInput(band, input => window.__sentBandInputs.push(input), 500)
  })

  // Case 0: Plain iframe rewritten via document.open() (same Document identity, wiped listeners) -> focus leaves address input into iframe -> Ctrl+Shift+S re-hooks and opens overlay.
  await page.focus('#address')
  await page.evaluate(() => {
    const plain = document.createElement('iframe')
    plain.id = 'plain-frame'
    document.body.append(plain)
    window.__plainFrame = plain
  })
  await page.evaluate(() => {
    const plain = window.__plainFrame
    window.__writeDocumentMode(plain.contentDocument, 'quirks', '<html><body><button id="plain-btn">Plain</button></body></html>')
    plain.focus()
    plain.contentDocument.getElementById('plain-btn').focus()
  })
  await page.keyboard.press('Control+Shift+S')
  await page.waitForSelector('.screenshot-capture-overlay', { timeout: 2000 })
  assert.equal(await page.locator('.screenshot-capture-overlay').count(), 1, 'overlay opens inside plain iframe rewritten via document.open()')
  await page.keyboard.press('Escape')
  await page.waitForFunction(() => !document.querySelector('.screenshot-capture-overlay'), { timeout: 2000 })
  await page.evaluate(() => { window.__plainFrame.remove() })

  // Case 1: Enter in address bar -> navigation rewrites mirrored iframe via document.open() (quirks mode) -> focus enters iframe -> Ctrl+Shift+S.
  await page.focus('#address')
  await page.keyboard.press('Enter')
  await page.evaluate(async () => {
    const renderer = window.__renderer
    await renderer.navigation.prepare('quirks')
    await renderer.ready()
    const doc = renderer.frame.contentDocument
    doc.body.innerHTML = '<button id="page-btn">Loaded</button>'
    renderer.frame.focus()
    doc.getElementById('page-btn').focus()
  })
  await page.keyboard.press('Control+Shift+S')
  await page.waitForSelector('.screenshot-capture-overlay', { timeout: 2000 })
  assert.equal(await page.locator('.screenshot-capture-overlay').count(), 1, 'overlay opens inside quirks/document.open mirrored iframe right after Enter')
  await page.keyboard.press('Escape')
  await page.waitForFunction(() => !document.querySelector('.screenshot-capture-overlay'), { timeout: 2000 })

  // Case 2: Enter in address bar -> navigation replaces srcdoc iframe -> focus enters new iframe -> Ctrl+Shift+S.
  await page.focus('#address')
  await page.keyboard.press('Enter')
  await page.evaluate(async () => {
    const renderer = window.__renderer
    await renderer.navigation.prepare('no-quirks')
    await renderer.ready()
    const doc = renderer.frame.contentDocument
    doc.body.innerHTML = '<a id="page-link" href="#">Link</a>'
    renderer.frame.focus()
    doc.getElementById('page-link').focus()
  })
  await page.keyboard.press('Control+Shift+S')
  await page.waitForSelector('.screenshot-capture-overlay', { timeout: 2000 })
  assert.equal(await page.locator('.screenshot-capture-overlay').count(), 1, 'overlay opens inside newly loaded srcdoc mirrored iframe right after Enter')
  await page.keyboard.press('Escape')
  await page.waitForFunction(() => !document.querySelector('.screenshot-capture-overlay'), { timeout: 2000 })

  // Case 3: Enter in native Chrome band canvas -> immediate Ctrl+Shift+S opens overlay without forwarding S to remote Chrome.
  await page.focus('#band')
  await page.keyboard.press('Enter')
  await page.keyboard.press('Control+Shift+S')
  await page.waitForSelector('.screenshot-capture-overlay', { timeout: 2000 })
  const bandInputs = await page.evaluate(() => window.__sentBandInputs)
  assert.equal(bandInputs.some(input => input.kind === 'key' && String(input.key).toLowerCase() === 's'), false, 'capture shortcut must not be forwarded to remote Chrome')
  await page.keyboard.press('Escape')
  await page.waitForFunction(() => !document.querySelector('.screenshot-capture-overlay'), { timeout: 2000 })
})

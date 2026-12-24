// SPDX-License-Identifier: AGPL-3.0-only
// Row 1740: Ctrl+Shift+S works while the keyboard is inside a mirrored page without a doctype. Its frame is written anew
// (document.open) right after the frame's own load event, which drops the listeners of the same Document object.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  stdin: {
    contents: `
      export { mountScreenshotCapture } from ${JSON.stringify(src('../src/screenshot/overlay.ts'))}
      export { writeDocumentMode } from ${JSON.stringify(src('../src/kernel/browser-mirror2-navigation.ts'))}
      export { BrowserMirror2Renderer } from ${JSON.stringify(src('../src/kernel/browser-mirror2.ts'))}
    `,
    resolveDir: src('..'),
    loader: 'ts',
  },
  bundle: true, format: 'iife', globalName: 'Capture', write: false,
  define: { 'import.meta.url': '"https://viewer.invalid/bundle.js"' },
})

test('the capture shortcut opens and Escape closes it from inside every kind of mirrored frame', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 } })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><body><input id="address"><div id="host"></div></body>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(async () => {
    window.Capture.mountScreenshotCapture({ client: () => null, attachmentId: () => null, binding: () => 'room', attach: async () => true, report: () => {} })
    window.renderer = new window.Capture.BrowserMirror2Renderer(document.getElementById('host'), async () => ({}))
    await window.renderer.ready()
  })
  const shortcut = async where => {
    await page.keyboard.press('Control+Shift+S')
    await page.locator('.screenshot-capture-overlay').waitFor({ state: 'attached', timeout: 2000 }).catch(() => assert.fail(`${where}: the shortcut opens nothing`))
    await page.keyboard.press('Escape')
    await page.locator('.screenshot-capture-overlay').waitFor({ state: 'detached', timeout: 2000 }).catch(() => assert.fail(`${where}: Escape does not close it`))
  }
  for (const mode of ['no-quirks', 'quirks', 'limited-quirks', 'quirks']) await t.test(`a ${mode} page`, async () => {
    await page.focus('#address')
    await page.evaluate(async mode => {
      await window.renderer.navigation.prepare(mode)
      const frame = window.renderer.frame, doc = frame.contentDocument
      doc.body.innerHTML = '<button>Loaded</button>'
      frame.style.visibility = 'visible'; frame.focus(); doc.querySelector('button').focus()
      if (doc.activeElement?.localName !== 'button') throw Error('the keyboard is not in the page')
    }, mode)
    await shortcut(mode)
  })
  await t.test('a frame inside the page that changes its mode later', async () => {
    await page.evaluate(async () => {
      const doc = window.renderer.frame.contentDocument, nested = doc.createElement('iframe')
      doc.body.append(nested)
      await new Promise(done => setTimeout(done, 100))
      window.Capture.writeDocumentMode(nested.contentDocument, 'no-quirks', '<html><body><button>Inner</button></body></html>')
      nested.focus(); nested.contentDocument.querySelector('button').focus()
    })
    await shortcut('nested frame')
  })
})

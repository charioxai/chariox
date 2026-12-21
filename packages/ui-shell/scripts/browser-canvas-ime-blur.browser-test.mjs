// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10 Row 1449: blurring a video-mode Browser canvas during an active IME composition
// must clear `composing` so keyboard input, paste, and navigation handover are never bricked.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel-browser/canvas-text-input.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'CanvasInput', write: false,
})

test('MP-08/MP-10 Row 1449: blurring canvas mid-IME clears composing and restores typing and paste', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHARIOX_BROWSER_TEST_CHROME || process.env.CHROMIUM_EXECUTABLE || '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const context = await browser.newContext({ viewport: { width: 800, height: 600 } })
  const page = await context.newPage()
  const cdp = await context.newCDPSession(page)
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({
      contentType: 'text/html',
      body: '<!doctype html><body><input id="outside" style="width:120px;height:30px"><canvas id="c" tabindex="0" width="400" height="300" style="display:block;width:400px;height:300px"></canvas></body>',
    })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  await page.evaluate(() => {
    window.__sent = []
    const canvas = document.getElementById('c')
    window.__unbind = CanvasInput.bindBrowserCanvasInput(canvas, input => window.__sent.push(input), 1041)
    canvas.focus()
  })

  // Start a genuine trusted IME composition on the hidden editing sink.
  await cdp.send('Input.imeSetComposition', { text: 'にほ', selectionStart: 2, selectionEnd: 2 })
  const duringIme = await page.evaluate(() => CanvasInput.browserCanvasInputState(document.getElementById('c')))
  assert.equal(duringIme.composing, true, 'real Chrome IME composition sets composing=true')

  // User clicks an outside input (e.g. URL bar or chat composer) mid-composition, blurring the sink.
  await page.click('#outside')
  const afterBlur = await page.evaluate(() => ({
    state: CanvasInput.browserCanvasInputState(document.getElementById('c')),
    sent: window.__sent.slice(),
  }))
  assert.equal(afterBlur.state.composing, false, 'blurring canvas mid-IME must clear composing=false')
  assert.equal(afterBlur.sent.length, 0, 'blurred/cancelled composition must not leak stray text into the canvas')

  // Focus returns to the canvas: ordinary typing and navigation keys must work immediately.
  await page.evaluate(() => document.getElementById('c').focus())
  await page.keyboard.type('hi')
  await page.keyboard.press('Enter')

  // Normal focused IME commit via Enter must still deliver the committed candidate cleanly.
  await cdp.send('Input.imeSetComposition', { text: '東京', selectionStart: 2, selectionEnd: 2 })
  await page.keyboard.press('Enter')

  const afterTyping = await page.evaluate(() => {
    const out = {
      state: CanvasInput.browserCanvasInputState(document.getElementById('c')),
      sent: window.__sent.slice(),
    }
    window.__unbind()
    return out
  })
  assert.equal(afterTyping.state.composing, false)
  assert.deepEqual(
    afterTyping.sent,
    [{ kind: 'text', text: 'h' }, { kind: 'text', text: 'i' }, { kind: 'key', key: 'Enter' }, { kind: 'text', text: '東京' }],
    `typing and focused IME commit after mid-IME blur must deliver normally, got ${JSON.stringify(afterTyping.sent)}`,
  )
})

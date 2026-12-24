// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 row 2099: a person who works with the keyboard keeps typing when the page copy gives way to video. The
// field that catches keys for the next copy held them for a minute and then dropped them, since no copy came.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  stdin: { contents: `export {startBrowserPage} from './kernel-browser/page-runtime.ts';export {bindBrowserCanvasInput} from './kernel-browser/canvas-text-input.ts'`, resolveDir: src('../src'), loader: 'ts' },
  bundle: true, format: 'iife', globalName: 'View', write: false, external: ['node:*'],
  plugins: [{ name: 'workspace', setup(b) {
    b.onResolve({ filter: /^@chariox\/kernel-transport\// }, args => ({ path: src(`../../kernel-transport/src/${args.path.split('/').slice(2).join('/')}.ts`) }))
  } }],
})

for (const elsewhere of [false, true]) test(`MP-08/MP-10 keys typed ${elsewhere ? 'in another field stay there' : 'on the page reach the video'} once it took over from the copy`, async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 } })
  await page.setContent('<!doctype html><input id="address"><div id="root" style="position:relative;width:600px;height:400px"><div id="wrap" style="position:absolute;inset:0"></div><canvas id="video" tabindex="0" hidden style="position:absolute;inset:0"></canvas></div>')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(() => {
    const container = document.getElementById('wrap'), canvas = document.getElementById('video')
    const frame = document.createElement('iframe'); container.append(frame)
    frame.contentDocument.body.innerHTML = '<input id="field">'
    const state = window.state = { sent: [], typed: [], errors: [], shows: [], mirrors: 0 }
    state.runtime = View.startBrowserPage({
      client: { localDaemonProtocolVersion: 1040, send: async () => ({}) }, binding: { tab_id: 't', generation: 1, device_scale_factor: 1 },
      container, canvas, onMode: mode => { state.mode = mode }, onError: message => { if (message) state.errors.push(message) }, onMirror() {}, transientFallbackRetryMs: 1500,
    }, {
      mirror: async () => { throw Error('v2 required') },
      mirror2: async (_t, _c, _b, handlers) => {
        state.mirrors++; state.handlers = handlers
        let copy = frame
        if (state.mirrors > 1) { copy = state.copy = document.createElement('iframe'); container.append(copy); copy.contentDocument.body.innerHTML = '<input id="field">'; copy.contentDocument.addEventListener('keydown', event => state.typed.push(event.key)) }
        return { renderer: { frame: copy, painted: true, documentId: 'd1', setInteractive(_on, focus) { if (focus) { copy.focus(); copy.contentDocument.getElementById('field').focus() } } }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} } },
      display: async () => { let closed = false; return { tabDisplay: true, viewport: { width: 600, height: 400 }, documentId: 'd1', park: async () => {},
        next: () => new Promise(resolve => state.shows.push(() => resolve(!closed))), input: async value => { state.sent.push(value) }, close: async () => { closed = true; for (const show of state.shows.splice(0)) show() } } },
    })
    View.bindBrowserCanvasInput(canvas, value => state.runtime.input(value), 1051)
  })
  await page.waitForFunction(() => window.state.handlers)
  await page.evaluate(() => {
    window.state.handlers.packet({ wire: 2, sequence: 1, document_id: 'd1', reset: true, snapshot_complete: true, css_width: 600, css_height: 400, scroll: [0, 0] })
    const frame = document.querySelector('#wrap iframe'); frame.focus(); frame.contentDocument.getElementById('field').focus()
  })
  if (elsewhere) await page.focus('#address')
  await page.evaluate(() => window.state.handlers.packet({ wire: 2, sequence: 2, fallback: 'byte_budget' }))
  await page.waitForFunction(() => window.state.shows.length > 0)
  if (!elsewhere) {
    await page.waitForFunction(() => document.activeElement?.dataset?.browserRecoveryTyping === '')
    await page.keyboard.press('a')
  }
  await page.evaluate(() => { for (const show of window.state.shows.splice(0)) show() })
  await page.waitForFunction(() => window.state.mode === 'video')
  await page.waitForTimeout(50)
  await page.keyboard.press('Enter'); await page.keyboard.press('b')
  await page.waitForTimeout(700)
  const out = await page.evaluate(() => ({ sent: window.state.sent, errors: window.state.errors, active: document.activeElement?.id, address: document.getElementById('address').value }))
  if (elsewhere) { assert.deepEqual(out.sent, []); assert.equal(out.active, 'address'); assert.equal(out.address, 'b') }
  else {
    assert.deepEqual(out.sent.map(value => value.text ?? value.key), ['a', 'Enter', 'b'])
    assert.deepEqual(out.errors.filter(message => !message.startsWith('Reconnecting')), [])
  }
  // The copy fits again and replaces the video: the keyboard stays with the page, or with the field the person went to.
  await page.waitForFunction(() => window.state.mirrors > 1, undefined, { timeout: 5000 })
  await page.evaluate(() => window.state.handlers.packet({ wire: 2, sequence: 1, document_id: 'd1', reset: true, snapshot_complete: true, css_width: 600, css_height: 400, scroll: [0, 0], focused: 'n2' }))
  await page.waitForFunction(() => window.state.mode === 'mirror')
  await page.waitForTimeout(50)
  await page.keyboard.press('c')
  const back = await page.evaluate(() => ({ typed: window.state.typed, field: window.state.copy.contentDocument.getElementById('field').value, sent: window.state.sent.length, address: document.getElementById('address').value }))
  if (elsewhere) { assert.deepEqual(back.typed, []); assert.equal(back.address, 'bc') }
  else { assert.deepEqual(back.typed, ['c'], 'the key typed after the copy came back reaches the copy'); assert.equal(back.field, 'c'); assert.equal(back.sent, 3) }
  await page.evaluate(() => window.state.runtime.close())
})

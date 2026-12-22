// SPDX-License-Identifier: AGPL-3.0-only
// Row 1556: a page that sends on Enter and breaks the line on Shift+Enter gets Shift+Enter as itself, never as Enter.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Mirror', write: false,
})

async function viewer(browser, options) {
  const page = await browser.newPage({ viewport: { width: 600, height: 400 }, ...options })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{--mirror-frame-width:600px;--mirror-frame-height:400px;width:600px;height:400px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(async () => {
    window.keys = []
    const renderer = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async action => {
      if (action.kind === 'key') window.keys.push(action.modifiers ? `${action.key}/${action.modifiers}` : action.key)
      return { accepted: true }
    })
    await renderer.ready()
    await renderer.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 1, base_sequence: null, reset: true, css_width: 600, css_height: 400,
      device_scale_factor: 1, snapshot_complete: true, scroll: [0, 0], focused: null,
      root: 'n1', ops: [], resources: [], tiles: [],
      nodes: [
        { id: 'n1', kind: 'document', parent: null },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'body', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'textarea', parent: 'n3', attrs: { id: 'box', rows: '4' } },
        { id: 'n5', kind: 'element', tag: 'div', parent: 'n3', attrs: { id: 'rich', contenteditable: 'true', style: 'height:80px' } },
      ],
    })
    window.field = id => renderer.frame.contentDocument.getElementById(id)
  })
  const sent = async (id, press) => {
    await page.evaluate(id => { window.field(id).focus(); window.keys.length = 0 }, id)
    await press(page.keyboard)
    return page.evaluate(() => window.keys)
  }
  return { page, sent }
}

test('Shift+Enter reaches the page as Shift+Enter and plain Enter as Enter, once each', async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const { page, sent } = await viewer(browser)
  for (const id of ['box', 'rich']) {
    assert.deepEqual(await sent(id, keys => keys.press('Shift+Enter')), ['Shift+Enter'], id)
    assert.deepEqual(await sent(id, keys => keys.press('Enter')), ['Enter'], id)
    assert.deepEqual(await sent(id, keys => keys.press('Control+Enter')), ['Enter/2'], id)
  }
  assert.equal(await page.evaluate(() => window.field('box').value), '\n\n', 'the text box shows both line breaks at once')
})

test('Shift+Enter while an input method composes stays with the input method', async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const { page, sent } = await viewer(browser)
  const cdp = await page.context().newCDPSession(page)
  assert.deepEqual(await sent('rich', async () => {
    await cdp.send('Input.imeSetComposition', { text: 'かん', selectionStart: 2, selectionEnd: 2 })
    await cdp.send('Input.dispatchKeyEvent', { type: 'rawKeyDown', key: 'Enter', code: 'Enter', modifiers: 8, windowsVirtualKeyCode: 229 })
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Enter', code: 'Enter', modifiers: 8, windowsVirtualKeyCode: 13 })
  }), [])
})

test('on a touch device Shift counts for Enter only when a Shift key was pressed', async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const { page, sent } = await viewer(browser, { hasTouch: true, isMobile: true })
  assert.equal(await page.evaluate(() => matchMedia('(pointer: coarse)').matches), true)
  const cdp = await page.context().newCDPSession(page)
  const capitalising = async () => {
    for (const type of ['rawKeyDown', 'keyUp']) await cdp.send('Input.dispatchKeyEvent', { type, key: 'Enter', code: 'Enter', modifiers: 8, windowsVirtualKeyCode: 13 })
  }
  assert.deepEqual(await sent('rich', capitalising), ['Enter'], 'an on-screen keyboard that capitalises the next letter')
  assert.deepEqual(await sent('rich', keys => keys.press('Shift+Enter')), ['Shift+Enter'], 'a keyboard connected to the phone')
  assert.deepEqual(await sent('rich', capitalising), ['Enter'])
})

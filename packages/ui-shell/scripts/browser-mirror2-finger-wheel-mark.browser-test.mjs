// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2271: whether the page takes the wheel (`page_wheel`, `chariox-wheel`) is asked only for a mouse. A finger must not need the
// answer: on text, on an inner list and on a map it does the same with every answer. The mouse wheel shows that the answers differ.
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

async function show(browser, answer) {
  const context = await browser.newContext({ viewport: { width: 400, height: 800 }, hasTouch: true }), page = await context.newPage()
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{--mirror-frame-width:400px;--mirror-frame-height:800px;width:400px;height:800px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(async answer => {
    const wait = ms => new Promise(resolve => setTimeout(resolve, ms)), sent = window.sent = []; let sequence = 0, at = 0
    const mark = answer === 'element' ? { 'chariox-wheel': '1' } : {}
    const run = async command => {
      if (command.op === 'mirror_subscribe') return { subscription_id: 's' }
      if (!['mirror_next', 'mirror_ack'].includes(command.op)) sent.push(command.action ?? command.input ?? command)
      if (command.op === 'mirror_input') { if (command.action.kind === 'scroll_to' && command.action.node_id === null) at = command.action.y; return {} }
      if (command.op !== 'mirror_next') return {}
      if (sequence) await wait(command.flush ? 5 : 200)
      const common = { wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd', sequence: ++sequence, css_width: 400, css_height: 800, device_scale_factor: 1, focused: null, selection: null, resources: [], tiles: [], scroll: [0, at], snapshot_complete: true, page_wheel: answer === 'page' }
      return sequence > 1 ? { ...common, reset: false, base_sequence: sequence - 1, ops: [] } : { ...common, reset: true, base_sequence: null, root: 'n1', nodes: [ // compact rows: id step, parent back, kind or tag, attributes
        [1, 0, 1], [1, 1, 'html'], [1, 1, 'body', { style: 'margin:0' }], [1, 1, 'div', { style: 'height:200px;touch-action:none;background:#cde', ...mark }], // a map takes the finger itself
        [1, 2, 'div', { style: 'height:200px;overflow:auto', ...mark }], [1, 1, 'div', { style: 'height:2000px;background:linear-gradient(red,blue)' }],
        [1, 4, 'div', { style: 'height:4000px;background:linear-gradient(green,yellow)', ...mark }]] }
    }
    const session = window.session = await Mirror.attachBrowserMirror2({ protocolVersion: 1051, request: async ({ KernelBrowser: { command } }) => ({ KernelBrowser: { result: await run(command) } }) },
      document.querySelector('#pane'), { tab_id: 't', generation: 1, device_scale_factor: 1 }, { failure: error => { window.failure = String(error) } })
    for (let i = 0; i < 200 && !session.renderer.painted; i++) await wait(10)
    session.renderer.setInteractive?.(true); await wait(100)
  }, answer)
  assert.equal(await page.evaluate(() => window.failure), undefined)
  const cdp = await context.newCDPSession(page), result = {}
  const state = () => page.evaluate(() => { const doc = session.renderer.frame.contentDocument, view = doc.defaultView, list = [...doc.querySelectorAll('div')].find(el => view.getComputedStyle(el).overflowY === 'auto'); const drag = sent.find(a => a.kind === 'drag'); return { page: Math.round(view.scrollY), list: Math.round(list.scrollTop), kinds: [...new Set(sent.splice(0).map(a => a.kind ?? a.op))].filter(kind => kind !== 'focus' && kind !== 'move' && kind !== 'leave').sort(), ...(drag ? { drag: [drag.x, drag.y, drag.to_x, drag.to_y].map(Math.round) } : {}) } })
  const back = () => page.evaluate(async () => { const doc = session.renderer.frame.contentDocument; doc.defaultView.scrollTo(0, 0); for (const el of doc.querySelectorAll('div')) el.scrollTop = 0; await new Promise(r => setTimeout(r, 400)); sent.length = 0 })
  for (const [name, y] of [['map', 180], ['list', 380], ['text', 700]]) {
    await back()
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: 200, y }] })
    for (let i = 1; i <= 12; i++) { await cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: 200, y: y - i * 10 }] }); await page.waitForTimeout(16) }
    await page.waitForTimeout(120); await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] }); await page.waitForTimeout(500)
    result[name] = await state()
  }
  await back(); await page.mouse.move(200, 600); await page.mouse.wheel(0, 120); await page.waitForTimeout(500); result.wheel = await state()
  assert.equal(await page.evaluate(() => window.failure), undefined)
  await context.close(); return result
}

test('a finger on text, a list and a map does the same whatever the page says about the wheel', async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const [none, element, whole] = await Promise.all(['no', 'element', 'page'].map(answer => show(browser, answer)))
  const near = (a, b) => Math.abs(a - b) <= 20
  for (const other of [element, whole]) for (const where of ['map', 'list', 'text']) {
    assert.deepEqual([other[where].kinds, other[where].drag], [none[where].kinds, none[where].drag], `${where}: the same goes to the page (${JSON.stringify([none, element, whole])})`)
    assert(near(other[where].page, none[where].page) && near(other[where].list, none[where].list), `${where}: the same moves here (${JSON.stringify([none, element, whole])})`)
  }
  assert(none.text.page > 50 && none.list.list > 50, `the finger scrolls text and list (${JSON.stringify(none)})`)
  assert(none.map.page === 0 && none.map.drag?.[1] - none.map.drag?.[3] === 120, `the finger moves the map in the page (${JSON.stringify(none)})`)
  assert(none.wheel.page > 50 && !none.wheel.kinds.includes('scroll') && element.wheel.kinds.includes('scroll') && whole.wheel.kinds.includes('scroll'), `a mouse wheel does use the answer (${JSON.stringify([none.wheel, element.wheel, whole.wheel])})`)
  console.log(JSON.stringify(none))
})

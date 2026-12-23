// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The pointer rests and the page scrolls under it: Chrome then hovers what is there now. No move comes with that, only the
// news of another element under the pointer, and the kernel's page has to hear of it to show the same.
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

async function viewer(t, above) {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 800 } })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{--mirror-frame-width:800px;--mirror-frame-height:800px;width:800px;height:800px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(async above => {
    const wait = ms => new Promise(resolve => setTimeout(resolve, ms))
    const sent = window.sent = []
    let sequence = 0, y = 0
    const run = async command => {
      if (command.op === 'mirror_subscribe') return { subscription_id: 's' }
      if (command.op === 'mirror_input') { sent.push(command.action); if (command.action.kind === 'scroll_to') y = command.action.y; return {} }
      if (command.op !== 'mirror_next') return {}
      if (sequence) await wait(command.flush ? 5 : 50)
      const common = { wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd', sequence: ++sequence, css_width: 800, css_height: 800, device_scale_factor: 1, focused: null, selection: null, resources: [], tiles: [], snapshot_complete: true, scroll: [0, y] }
      return sequence > 1 ? { ...common, reset: false, base_sequence: sequence - 1, ops: [] } : { ...common, reset: true, base_sequence: null, root: 'n1', nodes: [ // compact rows: id step, parent back, kind or tag, attributes
        [1, 0, 1], [1, 1, 'html'], [1, 1, 'body'], [1, 1, 'div', { style: `height:${above}px` }], [1, 2, 'div', { style: 'height:4500px' }]] }
    }
    const session = await Mirror.attachBrowserMirror2({ protocolVersion: 1051, request: async ({ KernelBrowser: { command } }) => ({ KernelBrowser: { result: await run(command) } }) },
      document.querySelector('#pane'), { tab_id: 't', generation: 1, device_scale_factor: 1 }, { failure: error => { window.failure = String(error) } })
    for (let i = 0; i < 200 && !session.renderer.painted; i++) await wait(10)
    session.renderer.setInteractive?.(true)
  }, above)
  return page
}

test('the page scrolls under a resting pointer: the kernel hovers what is there now', async t => {
  const page = await viewer(t, 500)
  await page.mouse.move(400, 300)
  await page.waitForTimeout(300)
  assert.deepEqual(await page.evaluate(() => sent.map(action => [action.kind, action.node_id])), [['move', 'n4']])
  await page.mouse.wheel(0, 400)
  await page.waitForTimeout(1200)
  const { actions, failure } = await page.evaluate(() => ({ actions: sent, failure: window.failure }))
  assert.equal(failure, undefined)
  assert.deepEqual(actions.filter(action => action.kind === 'move').map(action => action.node_id), ['n4', 'n5'], JSON.stringify(actions))
  assert.deepEqual([actions.at(-1).kind, actions.at(-1).y], ['scroll_to', 400], 'the page ends where the wheel took it')
})

test('an element from below the screen comes under the pointer: the kernel scrolls to it before it hovers it', async t => {
  const page = await viewer(t, 1000)
  await page.mouse.move(400, 300)
  await page.waitForTimeout(300)
  // A slow screen: the position of a follow-up scroll waits for its frame longer than the hover does.
  await page.evaluate(() => { const next = window.requestAnimationFrame.bind(window); window.requestAnimationFrame = run => setTimeout(() => next(run), 100) })
  await page.mouse.wheel(0, 10)
  await page.mouse.wheel(0, 890)
  await page.waitForTimeout(1200)
  const actions = await page.evaluate(() => sent.map(action => [action.kind, action.node_id ?? action.y]))
  assert.deepEqual(actions.filter(([kind]) => kind === 'move'), [['move', 'n4'], ['move', 'n5']], JSON.stringify(actions))
  const before = actions.slice(0, actions.findIndex(([, node]) => node === 'n5'))
  assert.deepEqual(before.at(-1), ['scroll_to', 900], JSON.stringify(actions))
})

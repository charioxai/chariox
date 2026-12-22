// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The kernel records a packet when a credit asks for it, in the order of the credits. A packet asked for before the answer to
// the viewer's last page scroll can show where the page stood before it: however late it is applied, it must not pull the
// page back. The kernel's own position after that scroll still counts. The kernel here records, answers and delays the same way.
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

async function viewer(t) {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 800 } })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{--mirror-frame-width:800px;--mirror-frame-height:800px;width:800px;height:800px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(async () => {
    const wait = ms => new Promise(resolve => setTimeout(resolve, ms))
    const kernel = window.kernel = { y: 0, sequence: 0, changed: true, answerDelay: 10, packetDelay: 5, inputDelay: 5, waiting: [], flushes: 0, wait }
    const step = () => {
      const credit = kernel.waiting[0]
      if (!credit || !kernel.changed && !credit.hurried && performance.now() < credit.until) return
      kernel.waiting.shift(); kernel.changed = false
      if (kernel.waiting[0]) kernel.waiting[0].until = performance.now() + kernel.waiting[0].wait
      const sequence = ++kernel.sequence, common = { wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd', sequence, css_width: 800, css_height: 800, device_scale_factor: 1, focused: null, selection: null, resources: [], tiles: [], snapshot_complete: true, scroll: [0, kernel.y] }
      const packet = sequence === 1 ? { ...common, reset: true, base_sequence: null, root: 'n1', nodes: [ // compact rows: id step, parent back, kind or tag, attributes
        [1, 0, 1], [1, 1, 'html'], [1, 1, 'body'], [1, 1, 'div', { style: 'height:5000px', ...(kernel.wheel ? { 'chariox-wheel': '1' } : {}) }]] }
        : { ...common, reset: false, base_sequence: sequence - 1, ops: [] }
      setTimeout(() => credit.resolve(packet), kernel.packetDelay); queueMicrotask(step)
    }
    setInterval(step, 5)
    kernel.change = () => { kernel.changed = true; step() }
    kernel.move = y => { kernel.y = y; kernel.change() }
    const run = async command => {
      if (command.op === 'mirror_subscribe') return { subscription_id: 's' }
      if (command.op === 'mirror_next') return new Promise(resolve => {
        if (command.flush) { kernel.flushes++; for (const credit of kernel.waiting) credit.hurried = true }
        kernel.waiting.push({ resolve, wait: command.wait_ms, until: performance.now() + command.wait_ms, hurried: command.flush === true }); step()
      })
      if (command.op === 'mirror_input') {
        const { action } = command
        await wait(kernel.inputDelay)
        if (kernel.refuse?.(action)) { await wait(kernel.answerDelay); throw Error('refused') }
        if (action.kind === 'scroll_to' && action.node_id === null) { kernel.move(action.y); kernel.after?.(action) }
        if (action.kind === 'scroll') { kernel.stepped = true; kernel.move(kernel.y + action.delta_y) }
        await wait(kernel.answerDelay)
      }
      return {}
    }
    kernel.start = async () => {
      const session = await Mirror.attachBrowserMirror2({ protocolVersion: 1051, request: async ({ KernelBrowser: { command } }) => ({ KernelBrowser: { result: await run(command) } }) },
        document.querySelector('#pane'), { tab_id: 't', generation: 1, device_scale_factor: 1 }, { failure: error => { kernel.failure = String(error) } })
      for (let i = 0; i < 200 && !session.renderer.painted; i++) await wait(10)
      session.renderer.setInteractive?.(true)
      const view = session.renderer.frame.contentWindow
      kernel.view = view; kernel.at = () => Math.round(view.scrollY); kernel.scroll = y => view.scrollTo(0, y)
      kernel.busy = async ms => { for (const end = performance.now() + ms; performance.now() < end;) { kernel.change(); await wait(20) } }
      await wait(100)
    }
  })
  return page
}

test('a packet recorded before the last scroll and applied late does not pull the page back', async t => {
  const page = await viewer(t)
  const out = await page.evaluate(async () => {
    const { kernel } = window
    await kernel.start(); kernel.scroll(486); await kernel.wait(700)
    kernel.packetDelay = 900 // a slow link: the packets recorded now are under way for 900 ms, the answers to inputs are not
    kernel.change(); await kernel.wait(30)
    kernel.scroll(600)
    let lowest = Infinity
    for (let i = 0; i < 150; i++) { lowest = Math.min(lowest, kernel.at()); await kernel.wait(10) }
    return { lowest, end: kernel.at(), kernel: kernel.y, failure: kernel.failure }
  })
  assert.deepEqual(out, { lowest: 600, end: 600, kernel: 600, failure: undefined })
})

test('a wheel step for the kernel\'s page does not bring back a position from before the viewer\'s own scroll', async t => {
  const page = await viewer(t)
  const out = await page.evaluate(async () => {
    const { kernel } = window
    kernel.wheel = true
    await kernel.start(); kernel.scroll(5); await kernel.wait(700)
    kernel.packetDelay = 200; kernel.inputDelay = 150
    kernel.change(); await kernel.wait(30)
    kernel.scroll(240); await kernel.wait(20)
    const target = kernel.view.document.querySelector('div')
    target.dispatchEvent(new kernel.view.WheelEvent('wheel', { bubbles: true, cancelable: true, composed: true, deltaY: 120, clientX: 100, clientY: 100 }))
    let lowest = Infinity
    for (let i = 0; i < 150; i++) { lowest = Math.min(lowest, kernel.at()); await kernel.wait(10) }
    return { stepped: kernel.stepped, lowest, end: kernel.at() }
  })
  assert.deepEqual(out, { stepped: true, lowest: 240, end: 360 })
})

test('where the page moves itself right after the viewer\'s scroll, the viewer follows, also when nothing changes afterwards', async t => {
  const page = await viewer(t)
  const out = await page.evaluate(async () => {
    const { kernel } = window
    await kernel.start(); await kernel.busy(200) // all credits are out
    kernel.after = () => { kernel.after = undefined; setTimeout(() => kernel.move(486), 40) }
    kernel.scroll(600); await kernel.wait(1200)
    const { flushes } = kernel
    await kernel.wait(1200)
    return { end: kernel.at(), flushes, later: kernel.flushes }
  })
  assert.equal(out.end, 486)
  assert.ok(out.flushes <= 1 && out.later === out.flushes, `asked again and again: ${JSON.stringify(out)}`)
})

test('after a refused scroll the kernel\'s position counts', async t => {
  const page = await viewer(t)
  const out = await page.evaluate(async () => {
    const { kernel } = window
    await kernel.start(); kernel.scroll(486); await kernel.wait(700)
    kernel.refuse = action => action.kind === 'scroll_to'
    kernel.scroll(600); await kernel.busy(1200)
    return kernel.at()
  })
  assert.equal(out, 486)
})

test('scrolling on a busy page asks for no extra packet', async t => {
  const page = await viewer(t)
  const out = await page.evaluate(async () => {
    const { kernel } = window
    await kernel.start()
    const busy = kernel.busy(1500)
    for (let y = 40; y <= 800; y += 40) { kernel.scroll(y); await kernel.wait(30) }
    await busy; await kernel.wait(300)
    return { end: kernel.at(), kernel: kernel.y, flushes: kernel.flushes }
  })
  assert.deepEqual(out, { end: 800, kernel: 800, flushes: 0 })
})

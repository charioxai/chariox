// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The page view splits wheel steps between its own copy and the kernel's page, which takes those over a drawing or another
// element that handles the wheel itself. The copy's eased scroll ends in one frame and reports it in the next: a step for the
// kernel's page in between must find that position there, and the report must not follow it, or it takes the step back.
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

async function viewer(t, scale = 1) {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage', '--window-size=900,900', `--force-device-scale-factor=${scale}`] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: null }) // the browser's own scale: an emulated one keeps scroll positions whole
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{--mirror-frame-width:800px;--mirror-frame-height:800px;width:800px;height:800px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(async () => {
    const wait = ms => new Promise(resolve => setTimeout(resolve, ms))
    const kernel = window.kernel = { y: 0, sequence: 0, changed: true, answerDelay: 10, packetDelay: 5, inputDelay: 5, waiting: [], steps: 0, positions: 0, sent: [], wait }
    const step = () => {
      const credit = kernel.waiting[0]
      if (!credit || !kernel.changed && !credit.hurried && performance.now() < credit.until) return
      kernel.waiting.shift(); kernel.changed = false
      if (kernel.waiting[0]) kernel.waiting[0].until = performance.now() + kernel.waiting[0].wait
      const sequence = ++kernel.sequence, common = { wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd', sequence, css_width: 800, css_height: 800, device_scale_factor: 1, focused: null, selection: null, resources: [], tiles: [], snapshot_complete: true, scroll: [0, kernel.y] }
      const packet = sequence === 1 ? { ...common, reset: true, base_sequence: null, root: 'n1', nodes: [ // compact rows: id step, parent back, kind or tag, attributes
        [1, 0, 1], [1, 1, 'html'], [1, 1, 'body'], [1, 1, 'div', { style: 'height:500px', 'chariox-wheel': '1' }], [1, 2, 'div', { style: 'height:4500px' }], [1, 3, 'div', { style: 'height:300px;overflow:auto' }], [1, 1, 'div', { style: 'height:2000px' }]] }
        : { ...common, reset: false, base_sequence: sequence - 1, ops: [] }
      setTimeout(() => credit.resolve(packet), kernel.packetDelay); queueMicrotask(step)
    }
    setInterval(step, 5)
    kernel.change = () => { kernel.changed = true; step() }
    kernel.move = y => { kernel.y = y; kernel.change() }
    const glide = async distance => { // a wheel step moves the page over some frames; a position set meanwhile ends it
      const mine = kernel.positions
      for (let i = 0; i < 6; i++) { await wait(16); if (kernel.positions !== mine) return; kernel.move(kernel.y + distance / 6) }
    }
    const run = async command => {
      if (command.op === 'mirror_subscribe') return { subscription_id: 's' }
      if (command.op === 'mirror_next') return new Promise(resolve => {
        if (command.flush) { for (const credit of kernel.waiting) credit.hurried = true }
        kernel.waiting.push({ resolve, wait: command.wait_ms, until: performance.now() + command.wait_ms, hurried: command.flush === true }); step()
      })
      if (command.op === 'mirror_input') {
        const { action } = command
        await wait(kernel.inputDelay)
        if (action.kind === 'scroll_to' && action.node_id === null) { kernel.positions++; kernel.sent.push(Math.round(action.y)); kernel.move(action.y) }
        if (action.kind === 'scroll') { kernel.steps++; void glide(action.delta_y) }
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
      const [taker, plain, list] = view.document.querySelectorAll('div')
      kernel.wheel = (over, deltaY = 120) => ({ taker, plain, list })[over].dispatchEvent(new view.WheelEvent('wheel', { bubbles: true, cancelable: true, composed: true, deltaY, clientX: 100, clientY: 100 }))
      await wait(100)
    }
  })
  return page
}

const run = async page => page.evaluate(async () => {
  const { kernel } = window
  await kernel.start(); kernel.inputDelay = 40
  kernel.wheel('plain')
  while (kernel.view.scrollY < 119.5) await kernel.wait(0) // the frame that ended the scroll: its scroll event comes with the next one
  kernel.wheel('taker')
  await kernel.wait(1200)
  return { view: kernel.at(), kernel: Math.round(kernel.y), steps: kernel.steps, positions: kernel.sent.slice(-1), failure: kernel.failure }
})

test('a step for the kernel\'s page right after the copy\'s scroll ended adds to it', async t => {
  for (let i = 0; i < 3; i++) assert.deepEqual(await run(await viewer(t)), { view: 240, kernel: 240, steps: 1, positions: [120], failure: undefined })
})

test('a position already sent is not sent again before the step', async t => {
  const page = await viewer(t)
  const out = await page.evaluate(async () => {
    const { kernel } = window
    await kernel.start()
    kernel.wheel('plain'); await kernel.wait(400)
    const before = kernel.sent.length
    kernel.wheel('taker'); await kernel.wait(1200)
    return { view: kernel.at(), kernel: Math.round(kernel.y), again: kernel.sent.length - before }
  })
  assert.deepEqual(out, { view: 240, kernel: 240, again: 0 })
})

test('a last frame of less than one pixel on a dense display does not take the step back', async t => {
  const page = await viewer(t, 2)
  const out = await page.evaluate(async () => {
    const { kernel } = window
    await kernel.start(); kernel.inputDelay = 40
    const now = performance.now.bind(performance)
    let clock = now(), held = 0
    performance.now = () => clock
    const frame = () => { // slow at the end, and less than one pixel before it until that position has gone out
      const y = kernel.view.scrollY
      if (y > 119 && held < 6) held++
      else clock += y < 110 ? 8 : 0.5
      if (y < 120) requestAnimationFrame(frame)
    }
    requestAnimationFrame(frame)
    kernel.wheel('plain')
    while (kernel.view.scrollY < 120) await kernel.wait(0)
    performance.now = now
    kernel.wheel('taker')
    await kernel.wait(1200)
    return { held, view: kernel.at(), kernel: Math.round(kernel.y), steps: kernel.steps, failure: kernel.failure }
  })
  assert.deepEqual(out, { held: 6, view: 240, kernel: 240, steps: 1, failure: undefined })
})

test('a last position sent before its scroll event does not go out again behind the step', async t => {
  const page = await viewer(t)
  const out = await page.evaluate(async () => {
    const { kernel } = window
    await kernel.start(); kernel.inputDelay = 40
    kernel.wheel('list'); kernel.wheel('plain') // two scrollers: the second one's position waits for the end of the frame
    while (kernel.view.scrollY < 120) await kernel.wait(0)
    kernel.wheel('taker')
    await kernel.wait(1200)
    return { view: kernel.at(), kernel: Math.round(kernel.y), steps: kernel.steps, failure: kernel.failure }
  })
  assert.deepEqual(out, { view: 240, kernel: 240, steps: 1, failure: undefined })
})

test('a step back to a position sent before the kernel moved the page goes out again', async t => {
  const page = await viewer(t)
  const out = await page.evaluate(async () => {
    const { kernel } = window
    await kernel.start()
    kernel.wheel('plain'); await kernel.wait(500)
    kernel.move(240); await kernel.wait(1200)
    const moved = kernel.at()
    kernel.wheel('plain', -120); kernel.wheel('taker')
    await kernel.wait(1200)
    return { moved, view: kernel.at(), kernel: Math.round(kernel.y), positions: kernel.sent.slice(-1), failure: kernel.failure }
  })
  assert.deepEqual(out, { moved: 240, view: 240, kernel: 240, positions: [120], failure: undefined })
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1667 (same-site slow load): clicking a text field and typing while the next page of the same site loads
// focuses that field without pressing a click, delivering the typed letters; buttons and other sites stay blocked.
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
    const kernel = window.kernel = { wait, document: 'one', url: 'https://a.example/form', loading: false, sequence: 0, reset: true, credits: [], held: [], took: [] }
    const deliver = () => {
      const credit = kernel.credits[0]
      if (!credit || !kernel.reset && performance.now() < credit.until) return
      kernel.credits.shift()
      const sequence = ++kernel.sequence
      const common = { wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: kernel.document, sequence, css_width: 800, css_height: 800, device_scale_factor: 1, focused: null, scroll: [0, 0], resources: [], tiles: [], selection: null, snapshot_complete: true }
      const packet = kernel.reset ? { ...common, url: kernel.url, reset: true, base_sequence: null, root: 'n1', nodes: [
        [1, 0, 1], [1, 1, 'html'], [1, 1, 'body'],
        [1, 1, 'button', { id: 'next', style: 'display:block;width:200px;height:60px' }],
        [1, 2, 'input', { id: 'name', name: 'name', type: 'text', style: 'display:block;width:200px;height:40px' }],
      ] } : { ...common, reset: false, base_sequence: sequence - 1, ops: [] }
      kernel.reset = false
      credit.resolve(packet)
    }
    setInterval(deliver, 5)
    const answer = ({ command, resolve, reject }) => {
      if (command.document_id !== kernel.document) return reject(Object.assign(Error('stale'), { code: 'user_domain_stale_reference' }))
      const { action } = command
      if (['click', 'focus', 'text', 'key'].includes(action.kind)) kernel.took.push(`${kernel.document} ${action.text ?? action.key ?? action.kind}`)
      resolve({})
    }
    const run = command => command.op === 'mirror_subscribe' ? Promise.resolve({ subscription_id: 's' })
      : command.op === 'mirror_next' ? new Promise((resolve, reject) => kernel.credits.push({ resolve, reject, until: performance.now() + (command.flush ? 0 : command.wait_ms) }))
        : command.op === 'mirror_input' ? new Promise((resolve, reject) => { const input = { command, resolve, reject }; if (kernel.loading) kernel.held.push(input); else answer(input) })
          : Promise.resolve({})
    kernel.open = (document, url) => { Object.assign(kernel, { document, url, loading: false, reset: true }); deliver(); for (const input of kernel.held.splice(0)) answer(input) }
    kernel.delta = () => { const credit = kernel.credits.shift(); if (!credit) return; const sequence = ++kernel.sequence; credit.resolve({ wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: kernel.document, sequence, css_width: 800, css_height: 800, device_scale_factor: 1, focused: null, scroll: [0, 0], resources: [], tiles: [], selection: null, snapshot_complete: true, reset: false, base_sequence: sequence - 1, ops: [] }) }
    const session = await Mirror.attachBrowserMirror2({ protocolVersion: 1051, request: async ({ KernelBrowser: { command } }) => ({ KernelBrowser: { result: await run(command) } }) },
      document.querySelector('#pane'), { tab_id: 't', generation: 1, device_scale_factor: 1 }, { failure: error => { kernel.failure = String(error) } }, { preserveFrameOnFailure: true })
    kernel.session = session
    for (let i = 0; i < 200 && !session.renderer.painted; i++) await wait(10)
    if (kernel.failure) throw Error(`mirror failed before paint: ${kernel.failure}`)
    session.renderer.setInteractive?.(true)
    kernel.clickEl = sel => {
      const doc = session.renderer.frame.contentDocument, el = doc.querySelector(sel), r = el.getBoundingClientRect()
      const { MouseEvent, PointerEvent } = doc.defaultView
      const at = { bubbles: true, cancelable: true, composed: true, button: 0, clientX: r.left + r.width / 2, clientY: r.top + r.height / 2 }
      el.dispatchEvent(new PointerEvent('pointerdown', { ...at, buttons: 1 }))
      el.dispatchEvent(new PointerEvent('pointerup', at))
      el.dispatchEvent(new MouseEvent('click', at))
    }
    kernel.key = key => {
      const doc = session.renderer.frame.contentDocument, at = doc.activeElement ?? doc.body
      at.dispatchEvent(new doc.defaultView.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }))
    }
  })
  return page
}

test('clicking a password field and typing while a same-site page loads focuses the field (no click) and delivers the letters', async t => {
  const page = await viewer(t)
  const result = await page.evaluate(async () => {
    kernel.loading = true
    kernel.clickEl('input')
    await kernel.wait(30)
    for (const ch of 'made') { kernel.key(ch); await kernel.wait(20) }
    kernel.open('two', 'https://a.example/next')
    await kernel.wait(900)
    return { took: kernel.took, failure: kernel.failure }
  })
  assert.deepEqual(result, { took: ['two focus', 'two m', 'two a', 'two d', 'two e'], failure: undefined })
})

test('clicking a button while a same-site page loads presses nothing and focuses nothing on the next document', async t => {
  const page = await viewer(t)
  const result = await page.evaluate(async () => {
    kernel.loading = true
    kernel.clickEl('button')
    await kernel.wait(30)
    kernel.open('two', 'https://a.example/next')
    await kernel.wait(900)
    return { took: kernel.took, failure: kernel.failure }
  })
  assert.deepEqual(result, { took: [], failure: undefined })
})

test('clicking a password field and typing while another site loads delivers nothing to the other site (o#3644 guard)', async t => {
  const page = await viewer(t)
  const result = await page.evaluate(async () => {
    kernel.loading = true
    kernel.clickEl('input')
    await kernel.wait(30)
    for (const ch of 'made') { kernel.key(ch); await kernel.wait(20) }
    kernel.open('two', 'https://b.example/next')
    await kernel.wait(900)
    return { took: kernel.took, failure: kernel.failure }
  })
  assert.deepEqual(result, { took: [], failure: undefined })
})

test('first letter is not dropped when a delta packet for the old document arrives before the same-site replacement document', async t => {
  const page = await viewer(t)
  const result = await page.evaluate(async () => {
    kernel.loading = true
    kernel.clickEl('input')
    await kernel.wait(30)
    // A late delta packet on document "one" advances this.sequence before document "two" arrives.
    kernel.delta()
    await kernel.wait(30)
    for (const ch of 'made') { kernel.key(ch); await kernel.wait(20) }
    // Kernel switches to "two" and refuses the held inputs BEFORE the viewer receives "two"'s mirror packet.
    kernel.document = 'two'
    kernel.url = 'https://a.example/next'
    kernel.loading = false
    for (const input of kernel.held.splice(0)) {
      if (input.command.document_id !== kernel.document) input.reject(Object.assign(Error('stale'), { code: 'user_domain_stale_reference' }))
    }
    await kernel.wait(40)
    // Now deliver document "two"'s mirror packet.
    kernel.open('two', 'https://a.example/next')
    await kernel.wait(900)
    return { took: kernel.took, failure: kernel.failure }
  })
  assert.deepEqual(result, { took: ['two focus', 'two m', 'two a', 'two d', 'two e'], failure: undefined })
})

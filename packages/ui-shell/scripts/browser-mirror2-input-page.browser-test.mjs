// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Typing and clicks stay with the page they were made for. While the next page loads the person still sees and uses the old one:
// what the kernel had not taken by then goes to another page of the same site at most, never to another site.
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
    // The kernel's page takes no input while the next one loads; an input for a page that is gone is refused.
    const kernel = window.kernel = { wait, document: 'one', url: 'https://a.example/form', loading: false, sequence: 0, reset: true, complete: true, credits: [], held: [], took: [], kept: [] }
    const deliver = () => {
      const credit = kernel.credits[0]
      if (!credit || !kernel.reset && performance.now() < credit.until) return
      kernel.credits.shift()
      const sequence = ++kernel.sequence, common = { wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: kernel.document, sequence, css_width: 800, css_height: 800, device_scale_factor: 1, focused: kernel.complete ? 'n5' : null, scroll: [0, 0], resources: [], tiles: [], selection: null, snapshot_complete: kernel.complete }
      const packet = kernel.reset ? { ...common, url: kernel.url, reset: true, base_sequence: null, root: 'n1', nodes: [
        [1, 0, 1], [1, 1, 'html'], [1, 1, 'body'], ...!kernel.complete ? [] : [[1, 1, 'button', { id: 'next', style: 'width:200px;height:60px' }], [1, 2, 'input', { id: 'name', type: 'text', style: 'width:200px;height:40px' }]]] }
        : { ...common, reset: false, base_sequence: sequence - 1, ops: [] }
      kernel.reset = false
      credit.resolve(packet)
    }
    setInterval(deliver, 5)
    const answer = ({ command, resolve, reject }) => {
      if (command.document_id !== kernel.document) return reject(Object.assign(Error('stale'), { code: 'user_domain_stale_reference' }))
      const { action } = command
      if (['click', 'text', 'key'].includes(action.kind)) kernel.took.push(`${kernel.document} ${action.text ?? action.key ?? action.kind}`)
      resolve({})
    }
    const run = command => command.op === 'mirror_subscribe' ? Promise.resolve({ subscription_id: 's' })
      : command.op === 'mirror_next' ? new Promise((resolve, reject) => kernel.credits.push({ resolve, reject, until: performance.now() + (command.flush ? 0 : command.wait_ms) }))
        : command.op === 'mirror_input' ? new Promise((resolve, reject) => { const input = { command, resolve, reject }; if (kernel.loading) kernel.held.push(input); else answer(input) })
          : Promise.resolve({})
    kernel.open = (document, url, complete = true) => { Object.assign(kernel, { document, url, complete, loading: false, reset: true }); deliver(); for (const input of kernel.held.splice(0)) answer(input) }
    const session = await Mirror.attachBrowserMirror2({ protocolVersion: 1051, request: async ({ KernelBrowser: { command } }) => ({ KernelBrowser: { result: await run(command) } }) },
      document.querySelector('#pane'), { tab_id: 't', generation: 1, device_scale_factor: 1 }, { failure: error => { kernel.failure = String(error) }, heldTyping: (action, document, pin) => kernel.kept.push([action.kind, document, typeof pin]) }, { preserveFrameOnFailure: true })
    kernel.session = session
    for (let i = 0; i < 200 && !session.renderer.painted; i++) await wait(10)
    session.renderer.setInteractive?.(true)
    kernel.key = key => { const doc = [...document.querySelectorAll('#pane iframe')].find(frame => getComputedStyle(frame).visibility === 'visible').contentDocument, at = doc.activeElement ?? doc.body; at.dispatchEvent(new doc.defaultView.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })) }
    session.renderer.frame.contentDocument.querySelector('input').focus()
    await wait(100)
  })
  return page
}

/** Letters typed in the shown page while the next one loads, then that page opens and one more letter is typed there. */
const typedWhileLoading = (page, url) => page.evaluate(async url => {
  kernel.key('0'); await kernel.wait(50)
  kernel.loading = true
  for (const key of 'made') { kernel.key(key); await kernel.wait(20) }
  kernel.open('two', url); await kernel.wait(1200)
  kernel.session.renderer.frame.contentDocument.querySelector('input').focus(); kernel.key('!'); await kernel.wait(200)
  return { took: kernel.took, failure: kernel.failure }
}, url)

test('typing for one site does not go to another one', async t => {
  assert.deepEqual(await typedWhileLoading(await viewer(t), 'https://b.example/form'), { took: ['one 0', 'two !'], failure: undefined })
})

test('typing goes to no page whose site is unknown', async t => {
  assert.deepEqual(await typedWhileLoading(await viewer(t), 'about:blank'), { took: ['one 0', 'two !'], failure: undefined })
})

test('typing while the same page reloads still arrives there, once and in order', async t => {
  assert.deepEqual(await typedWhileLoading(await viewer(t), 'https://a.example/form'), { took: ['one 0', 'two m', 'two a', 'two d', 'two e', 'two !'], failure: undefined })
})

/** The next page has begun but shows nothing yet, so the old one is still on screen: letters typed there wait for it. */
const typedBeforeItShows = (page, url, seen) => page.evaluate(async ({ url, seen }) => {
  if (seen) kernel.session.renderer.seenDocument = () => seen === 'nothing' ? undefined : seen
  kernel.open('two', url, false); await kernel.wait(100)
  for (const key of 'made') { kernel.key(key); await kernel.wait(20) }
  const waited = kernel.took.length === 0
  kernel.open('two', url); await kernel.wait(1200)
  return { waited, took: kernel.took, failure: kernel.failure }
}, { url, seen })

test('letters typed ahead on the old page follow to its own site only', async t => {
  assert.deepEqual(await typedBeforeItShows(await viewer(t), 'https://a.example/next'), { waited: true, took: ['two m', 'two a', 'two d', 'two e'], failure: undefined })
  assert.deepEqual(await typedBeforeItShows(await viewer(t), 'https://b.example/form'), { waited: true, took: [], failure: undefined })
})

test('letters typed for the next page while the video already shows it arrive there, whatever copy lies under the video', async t => {
  assert.deepEqual(await typedBeforeItShows(await viewer(t), 'https://b.example/form', 'two'), { waited: true, took: ['two m', 'two a', 'two d', 'two e'], failure: undefined })
})

test('letters typed before the tab showed any page go to its first page', async t => {
  assert.deepEqual(await typedBeforeItShows(await viewer(t), 'https://b.example/form', 'nothing'), { waited: true, took: ['two m', 'two a', 'two d', 'two e'], failure: undefined })
})

test('letters typed on the kept copy of a page visited before go to that page when it opens again', async t => {
  const page = await viewer(t)
  assert.deepEqual(await page.evaluate(async () => {
    kernel.open('two', 'https://b.example/form'); await kernel.wait(1200)
    const { renderer } = kernel.session, kept = renderer.showHistoryPreview('https://a.example/form', 800, 800)
    renderer.holdForHandover()
    for (const key of 'made') { kernel.key(key); await kernel.wait(20) }
    kernel.open('three', 'https://a.example/form'); await kernel.wait(400); renderer.handover(true); await kernel.wait(800)
    return { kept, took: kernel.took, failure: kernel.failure }
  }), { kept: true, took: ['three m', 'three a', 'three d', 'three e'], failure: undefined })
})

test('what still waits when the copy ends is handed over with its page and its place on it', async t => {
  const page = await viewer(t)
  assert.deepEqual(await page.evaluate(async () => {
    const doc = kernel.session.renderer.frame.contentDocument, { MouseEvent, PointerEvent } = doc.defaultView
    const press = () => { const at = { bubbles: true, cancelable: true, composed: true, button: 0, clientX: 50, clientY: 30 }; const button = doc.querySelector('button')
      button.dispatchEvent(new PointerEvent('pointerdown', { ...at, buttons: 1 })); button.dispatchEvent(new PointerEvent('pointerup', at)); button.dispatchEvent(new MouseEvent('click', at)) }
    kernel.loading = true
    for (let i = 0; i < 4; i++) { press(); await kernel.wait(20) }
    for (const credit of kernel.credits.splice(0)) credit.reject(Object.assign(Error('gone'), { code: 'user_domain_stale_reference' }))
    await kernel.wait(200)
    return { ended: kernel.failure, clicks: [...new Set(kernel.kept.filter(([kind]) => kind === 'click').map(String))] }
  }), { ended: 'Error: gone', clicks: ['click,one,function'] })
})

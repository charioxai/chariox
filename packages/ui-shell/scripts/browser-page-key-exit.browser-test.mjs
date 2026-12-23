// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: focusBeyond() includes contenteditable controls, first <summary>
// of <details>, and open Shadow DOM focusables in composed tree order while skipping controls
// inside inert/hidden shadow hosts and the browser frame itself.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel-browser/page-key-exit.ts')],
  bundle: true, format: 'iife', globalName: 'PageKeyExit', write: false,
})

test('MP-08/MP-10 Row 1449: focusBeyond reaches contenteditable, details summary, and open Shadow DOM stops while respecting inert/hidden shadow hosts', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({
      contentType: 'text/html',
      body: `<!doctype html>
        <div id="before-shadow"></div>
        <div id="inert-shadow" inert></div>
        <div id="frame" tabindex="0" style="width:200px;height:100px">
          <button id="inside-frame">Inside</button>
        </div>
        <div id="hidden-shadow" hidden></div>
        <div id="ce-false" contenteditable="false">Not editable</div>
        <div id="ce-invalid" contenteditable="bogus">Invalid editable</div>
        <div id="ce-neg" contenteditable="true" tabindex="-1" style="min-height:20px">Not tab stop</div>
        <div id="ce-true" contenteditable="true" style="min-height:20px">Composer</div>
        <details id="det"><summary id="sum1">First summary</summary><summary id="sum2">Second summary</summary><p>Body</p></details>
        <div id="after-shadow"></div>
        <button id="after-btn">After</button>
      `,
    })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    const beforeHost = document.getElementById('before-shadow')
    const beforeSr = beforeHost.attachShadow({ mode: 'open' })
    beforeSr.innerHTML = '<button id="shadow-before-btn">Before Shadow</button>'

    const inertHost = document.getElementById('inert-shadow')
    const inertSr = inertHost.attachShadow({ mode: 'open' })
    inertSr.innerHTML = '<button id="shadow-inert-btn">Inert Shadow</button>'

    const hiddenHost = document.getElementById('hidden-shadow')
    const hiddenSr = hiddenHost.attachShadow({ mode: 'open' })
    hiddenSr.innerHTML = '<button id="shadow-hidden-btn">Hidden Shadow</button>'

    const afterHost = document.getElementById('after-shadow')
    const afterSr = afterHost.attachShadow({ mode: 'open' })
    afterSr.innerHTML = '<button id="shadow-after-btn">After Shadow</button>'

    const deepActiveId = () => {
      let el = document.activeElement
      while (el?.shadowRoot?.activeElement) el = el.shadowRoot.activeElement
      return el?.id ?? null
    }

    const frame = document.getElementById('frame')

    // 1. Forward from frame: skips hidden-shadow, ce-false, ce-invalid -> lands on ce-true.
    frame.focus()
    PageKeyExit.focusBeyond(frame, false)
    const forward1 = deepActiveId()

    // 2. Remove ce-true -> forward from frame lands on details > summary#sum1 (NOT sum2).
    document.getElementById('ce-true').remove()
    frame.focus()
    PageKeyExit.focusBeyond(frame, false)
    const forward2 = deepActiveId()

    // 3. Remove details -> forward from frame lands on open shadow button#shadow-after-btn (before light button#after-btn).
    document.getElementById('det').remove()
    frame.focus()
    PageKeyExit.focusBeyond(frame, false)
    const forward3 = deepActiveId()

    // 4. Backward from frame: skips inert-shadow -> lands on open shadow button#shadow-before-btn.
    frame.focus()
    PageKeyExit.focusBeyond(frame, true)
    const backward1 = deepActiveId()

    return { forward1, forward2, forward3, backward1 }
  })

  assert.deepEqual(out, {
    forward1: 'ce-true',
    forward2: 'sum1',
    forward3: 'shadow-after-btn',
    backward1: 'shadow-before-btn',
  })
})

// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: verify pointerFocusTarget() and forwardsDrag() traverse composed
// ancestors across assignedSlot and ShadowRoot boundaries.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-drag.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Drag', write: false,
})

test('Row 1449: pointerFocusTarget and forwardsDrag follow slotted shadow ancestors', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())

  const page = await browser.newPage({ viewport: { width: 640, height: 400 }, deviceScaleFactor: 2 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><iframe id="f" style="width:600px;height:360px;border:0"></iframe>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    const doc = document.querySelector('#f').contentDocument
    doc.open()
    doc.write('<!doctype html><style>*{margin:0}</style><body></body>')
    doc.close()

    // 1. Slotted label inside a Shadow DOM <button><slot></slot></button> must focus the shadow <button>.
    const btnHost = doc.createElement('div')
    const btnShadow = btnHost.attachShadow({ mode: 'open' })
    btnShadow.innerHTML = '<button id="inner-btn"><slot></slot></button>'
    const slottedLabel = doc.createElement('span')
    slottedLabel.textContent = 'Save'
    btnHost.appendChild(slottedLabel)
    doc.body.appendChild(btnHost)
    const slottedBtnFocus = Drag.pointerFocusTarget(slottedLabel)?.id ?? null

    // 2. Slotted <button> inside a Shadow DOM <div inert><slot></slot></div> must return null.
    const inertHost = doc.createElement('div')
    const inertShadow = inertHost.attachShadow({ mode: 'open' })
    inertShadow.innerHTML = '<div inert><slot></slot></div>'
    const inertBtn = doc.createElement('button')
    inertBtn.textContent = 'Disabled by shadow inert'
    inertHost.appendChild(inertBtn)
    doc.body.appendChild(inertHost)
    const slottedInertFocus = Drag.pointerFocusTarget(inertBtn)

    // 3. Slotted text thumb inside a Shadow DOM <div role="slider"><slot></slot></div> must forward drag.
    const sliderHost = doc.createElement('div')
    const sliderShadow = sliderHost.attachShadow({ mode: 'open' })
    sliderShadow.innerHTML = '<div role="slider" style="width:200px;height:32px"><slot></slot></div>'
    const thumb = doc.createElement('span')
    thumb.textContent = '50%'
    sliderHost.appendChild(thumb)
    doc.body.appendChild(sliderHost)
    const box = thumb.getBoundingClientRect()
    const sliderDrag = Drag.forwardsDrag(doc, thumb, box.left + box.width / 2, box.top + box.height / 2)

    return { slottedBtnFocus, slottedInertFocus, sliderDrag }
  })

  await page.close()
  assert.deepEqual(out, {
    slottedBtnFocus: 'inner-btn',
    slottedInertFocus: null,
    sliderDrag: true,
  })
})

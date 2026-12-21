// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: pointerFocusTarget and forwardsDrag walk composed Shadow DOM
// ancestors (assignedSlot -> parentElement -> ShadowRoot.host) and discover host shadowRoots.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-drag.ts')],
  bundle: true, format: 'iife', globalName: 'Drag', write: false,
})

test('MP-08/MP-10 Row 1449: pointerFocusTarget and forwardsDrag respect slotted Shadow DOM widgets, inert, and text', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: `<!doctype html>
      <style>body{margin:16px;font:16px/24px sans-serif}</style>
      <div id="btnHost"><span id="slottedLbl">Click</span></div>
      <div id="inertHost"><button id="inertSlottedBtn">Blocked</button></div>
      <div id="sliderHost"><span id="slottedThumb">50%</span></div>
      <div id="lightSlider" role="slider" aria-valuenow="50"><div id="thumbHost"></div></div>
      <div id="plainHost"><span id="plainText">Selectable slotted text</span></div>
      <div id="textHost" style="display:block;width:300px;height:30px"></div>` })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    // 1) Shadow <button><slot></slot></button> with light slotted <span>
    const btnSr = document.getElementById('btnHost').attachShadow({ mode: 'open' })
    btnSr.innerHTML = '<button id="shadowBtn"><slot></slot></button>'
    const focusSlottedBtn = Drag.pointerFocusTarget(document.getElementById('slottedLbl'))?.id ?? null

    // 2) Shadow <div inert><slot></slot></div> wrapping light <button>
    const inertSr = document.getElementById('inertHost').attachShadow({ mode: 'open' })
    inertSr.innerHTML = '<div inert><slot></slot></div>'
    const focusUnderShadowInert = Drag.pointerFocusTarget(document.getElementById('inertSlottedBtn'))?.id ?? null

    // 3) Shadow <div role="slider"><slot></slot></div> with selectable light slotted thumb text
    const sliderSr = document.getElementById('sliderHost').attachShadow({ mode: 'open' })
    sliderSr.innerHTML = '<div role="slider" style="display:inline-block"><slot></slot></div>'
    const slottedThumb = document.getElementById('slottedThumb')
    const r3 = slottedThumb.getBoundingClientRect()
    const dragSlottedSlider = Drag.forwardsDrag(document, slottedThumb, r3.left + 4, r3.top + r3.height / 2)

    // 4) Light <div role="slider"> containing Shadow DOM thumb element with selectable text
    const thumbSr = document.getElementById('thumbHost').attachShadow({ mode: 'open' })
    thumbSr.innerHTML = '<span id="innerThumb">50%</span>'
    const innerThumb = thumbSr.getElementById('innerThumb')
    const r4 = innerThumb.getBoundingClientRect()
    const dragShadowSlider = Drag.forwardsDrag(document, innerThumb, r4.left + 4, r4.top + r4.height / 2)

    // 5) Negative control: plain Shadow wrapper around selectable slotted text must NOT forward drag
    const plainSr = document.getElementById('plainHost').attachShadow({ mode: 'open' })
    plainSr.innerHTML = '<div><slot></slot></div>'
    const plainText = document.getElementById('plainText')
    const r5 = plainText.getBoundingClientRect()
    const dragPlainSlottedText = Drag.forwardsDrag(document, plainText, r5.left + 4, r5.top + r5.height / 2)

    // 6) Host element whose own ShadowRoot holds selectable text: forwardsDrag on the host over its text must allow selection (false)
    const textHost = document.getElementById('textHost')
    const textSr = textHost.attachShadow({ mode: 'open' })
    textSr.innerHTML = '<span id="hostText">Shadow text line</span>'
    const hostSpan = textSr.getElementById('hostText')
    const r6 = hostSpan.getBoundingClientRect()
    const dragOnShadowHostText = Drag.forwardsDrag(document, textHost, r6.left + 4, r6.top + r6.height / 2)

    return { focusSlottedBtn, focusUnderShadowInert, dragSlottedSlider, dragShadowSlider, dragPlainSlottedText, dragOnShadowHostText }
  })

  assert.equal(out.focusSlottedBtn, 'shadowBtn', 'pointerFocusTarget must find Shadow DOM <button> via assignedSlot')
  assert.equal(out.focusUnderShadowInert, null, 'pointerFocusTarget must honor inert on a Shadow DOM ancestor via assignedSlot')
  assert.equal(out.dragSlottedSlider, true, 'forwardsDrag must treat slotted child of Shadow DOM [role="slider"] as widget drag')
  assert.equal(out.dragShadowSlider, true, 'forwardsDrag must treat Shadow DOM child of light [role="slider"] as widget drag')
  assert.equal(out.dragPlainSlottedText, false, 'forwardsDrag must preserve local text selection on non-widget slotted text')
  assert.equal(out.dragOnShadowHostText, false, 'forwardsDrag on Shadow host over its ShadowRoot text must preserve text selection')
})

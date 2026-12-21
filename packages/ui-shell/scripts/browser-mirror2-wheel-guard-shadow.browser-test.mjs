// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: guardMirrorWheel() and mirrorSelectionClick() follow composed
// Shadow DOM targets, slot-wrapped interactive controls, contenteditable="false" boundaries,
// and Shadow DOM text selections (getComposedRanges).
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel-browser/mirror-wheel-guard.ts')],
  bundle: true, format: 'iife', globalName: 'GuardMod', write: false,
})

test('MP-08/MP-10 Row 1449: mirror-wheel-guard honors composed Shadow DOM controls and Shadow DOM text selections', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>body{margin:20px;font:16px sans-serif}</style><div id="root"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const setup = await page.evaluate(() => {
    const root = document.getElementById('root')
    root.innerHTML = `
      <div id="inputHost" style="margin-bottom:16px"></div>
      <div id="btnHost" style="margin-bottom:16px"><span id="slottedLabel">Slotted Button</span></div>
      <div id="articleHost" style="margin-bottom:16px"></div>
    `
    const srIn = document.getElementById('inputHost').attachShadow({ mode: 'open' })
    srIn.innerHTML = '<input id="shadowInput" value="hello shadow world" style="width:220px;height:30px">'

    const srBtn = document.getElementById('btnHost').attachShadow({ mode: 'open' })
    srBtn.innerHTML = '<button id="shadowBtn" style="padding:8px 16px"><slot></slot></button>'

    const srArt = document.getElementById('articleHost').attachShadow({ mode: 'open' })
    srArt.innerHTML = '<p id="shadowPara" style="margin:0;padding:4px">Selectable text inside open shadow root</p>'

    window.__clicks = { input: 0, btn: 0, para: 0 }
    srIn.getElementById('shadowInput').addEventListener('click', () => { window.__clicks.input++ })
    srBtn.getElementById('shadowBtn').addEventListener('click', () => { window.__clicks.btn++ })
    srArt.getElementById('shadowPara').addEventListener('click', () => { window.__clicks.para++ })

    window.__disposeGuard = GuardMod.guardMirrorWheel(document)

    const rectOf = el => { const r = el.getBoundingClientRect(); return { x: r.left, y: r.top, w: r.width, h: r.height } }
    return {
      inputRect: rectOf(srIn.getElementById('shadowInput')),
      btnRect: rectOf(document.getElementById('slottedLabel')),
      paraRect: rectOf(srArt.getElementById('shadowPara')),
    }
  })

  // 1. Real trusted drag (>4 px) inside Shadow DOM <input>: click MUST NOT be swallowed!
  await page.mouse.move(setup.inputRect.x + 12, setup.inputRect.y + 15)
  await page.mouse.down()
  await page.mouse.move(setup.inputRect.x + 80, setup.inputRect.y + 15)
  await page.mouse.up()

  // 2. Real trusted drag (>4 px) on light-DOM label slotted inside Shadow DOM <button>: click MUST NOT be swallowed!
  await page.mouse.move(setup.btnRect.x + 5, setup.btnRect.y + 8)
  await page.mouse.down()
  await page.mouse.move(setup.btnRect.x + 35, setup.btnRect.y + 8)
  await page.mouse.up()

  // 3. Programmatic Shadow DOM selection + direct mirrorSelectionClick check on the shadow <p> AND on its host:
  const selCheck = await page.evaluate(() => {
    const srArt = document.getElementById('articleHost').shadowRoot
    const p = srArt.getElementById('shadowPara')
    const txt = p.firstChild
    const sel = document.getSelection()
    sel.setBaseAndExtent(txt, 0, txt, 10)
    const onPara = GuardMod.mirrorSelectionClick(document, p)
    const onHost = GuardMod.mirrorSelectionClick(document, document.getElementById('articleHost'))
    const clicks = { ...window.__clicks }
    window.__disposeGuard()
    return { clicks, onPara, onHost }
  })

  assert.equal(selCheck.clicks.input, 1, `trusted drag-click inside Shadow DOM <input> must not be swallowed (got ${selCheck.clicks.input})`)
  assert.equal(selCheck.clicks.btn, 1, `trusted drag-click on label slotted inside Shadow DOM <button> must not be swallowed (got ${selCheck.clicks.btn})`)
  assert.equal(selCheck.onPara, true, 'mirrorSelectionClick must recognize active selection inside Shadow DOM <p>')
  assert.equal(selCheck.onHost, true, 'mirrorSelectionClick must recognize active Shadow DOM selection when target is retargeted host')
})

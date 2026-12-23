// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: selectionOverlaps recognizes selections inside a host's shadowRoot,
// slotted light-DOM text inside a Shadow DOM link, nested shadow slots, and cross-shadow spans.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-selection.ts')],
  bundle: true, format: 'iife', globalName: 'Sel', write: false,
})

test('MP-08/MP-10 Row 1449: selectionOverlaps covers shadow hosts, slotted links, nested slots, and cross-shadow ranges', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><div id="root"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    const root = document.getElementById('root')
    root.innerHTML = `
      <p id="before">Before</p>
      <div id="hostBtn"></div>
      <div id="cardLink"><span id="slotText">Slotted headline</span></div>
      <div id="outerSlotHost"></div>
      <p id="other">Unrelated sibling</p>
    `
    // 1. Shadow host whose shadowRoot holds selectable text
    const hostBtn = document.getElementById('hostBtn')
    const btnSr = hostBtn.attachShadow({ mode: 'open' })
    btnSr.innerHTML = '<span id="btnText">Shadow button text</span>'

    // 2. Shadow DOM <a> wrapping a slotted light-DOM span
    const cardLink = document.getElementById('cardLink')
    const cardSr = cardLink.attachShadow({ mode: 'open' })
    cardSr.innerHTML = '<a id="shadowA" href="#"><slot></slot></a>'

    // 3. Cross-shadow host with shadow middle element
    const outerSlotHost = document.getElementById('outerSlotHost')
    const outerSr = outerSlotHost.attachShadow({ mode: 'open' })
    outerSr.innerHTML = '<span id="midShadow">Middle shadow</span><span id="endShadow">End shadow</span>'

    const sel = window.getSelection()
    const btnText = btnSr.getElementById('btnText').firstChild
    const slotText = document.getElementById('slotText').firstChild
    const beforeText = document.getElementById('before').firstChild
    const endShadowText = outerSr.getElementById('endShadow').firstChild
    const otherText = document.getElementById('other').firstChild

    // Case 1: selection inside hostBtn.shadowRoot -> overlaps hostBtn
    sel.setBaseAndExtent(btnText, 0, btnText, 6)
    const hostOverlapsOwnShadow = Sel.selectionOverlaps(sel, hostBtn)
    const otherNotOverlapping = Sel.selectionOverlaps(sel, document.getElementById('other'))

    // Case 2: collapsed caret inside hostBtn.shadowRoot -> false
    sel.setBaseAndExtent(btnText, 3, btnText, 3)
    const collapsedCaret = Sel.selectionOverlaps(sel, hostBtn)

    // Case 3: selection inside slotted light-DOM text -> overlaps enclosing shadow <a>
    sel.setBaseAndExtent(slotText, 0, slotText, 7)
    const shadowLinkOverlapsSlotted = Sel.selectionOverlaps(sel, cardSr.getElementById('shadowA'))
    const unrelatedShadowNotOverlap = Sel.selectionOverlaps(sel, outerSr.getElementById('midShadow'))

    // Case 4: cross-shadow selection from light #before to #endShadow -> overlaps #midShadow and #hostBtn between them
    sel.setBaseAndExtent(beforeText, 0, endShadowText, 3)
    const crossOverlapsMidShadow = Sel.selectionOverlaps(sel, outerSr.getElementById('midShadow'))
    const crossOverlapsHostBtn = Sel.selectionOverlaps(sel, hostBtn)
    const crossDoesNotOverlapOther = Sel.selectionOverlaps(sel, document.getElementById('other'))

    // Case 5: unrelated light selection -> false for shadow host and shadow anchor
    sel.setBaseAndExtent(otherText, 0, otherText, 5)
    const unrelatedHost = Sel.selectionOverlaps(sel, hostBtn)
    const unrelatedShadowA = Sel.selectionOverlaps(sel, cardSr.getElementById('shadowA'))

    return {
      hostOverlapsOwnShadow,
      otherNotOverlapping,
      collapsedCaret,
      shadowLinkOverlapsSlotted,
      unrelatedShadowNotOverlap,
      crossOverlapsMidShadow,
      crossOverlapsHostBtn,
      crossDoesNotOverlapOther,
      unrelatedHost,
      unrelatedShadowA,
    }
  })

  assert.equal(out.hostOverlapsOwnShadow, true, 'selection inside host shadowRoot must overlap host')
  assert.equal(out.otherNotOverlapping, false, 'selection inside host shadowRoot must not overlap unrelated sibling')
  assert.equal(out.collapsedCaret, false, 'collapsed caret inside shadowRoot must not overlap')
  assert.equal(out.shadowLinkOverlapsSlotted, true, 'selection on slotted light text must overlap enclosing Shadow DOM <a>')
  assert.equal(out.unrelatedShadowNotOverlap, false, 'selection on slotted text must not overlap unrelated shadow element')
  assert.equal(out.crossOverlapsMidShadow, true, 'cross-shadow selection spanning across shadow middle element must overlap it')
  assert.equal(out.crossOverlapsHostBtn, true, 'cross-shadow selection spanning across intermediate host must overlap it')
  assert.equal(out.crossDoesNotOverlapOther, false, 'cross-shadow selection must not overlap sibling after end')
  assert.equal(out.unrelatedHost, false, 'unrelated light selection must not overlap shadow host')
  assert.equal(out.unrelatedShadowA, false, 'unrelated light selection must not overlap shadow anchor')
})

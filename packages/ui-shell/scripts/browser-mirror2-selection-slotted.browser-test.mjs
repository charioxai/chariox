// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: selectionOverlaps must discover enclosing ShadowRoots through
// parentElement+assignedSlot and match slotted elements spanned by a Shadow DOM selection.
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

test('MP-08/MP-10 Row 1449: selectionOverlaps handles slotted descendants and cross-shadow selections', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><div id="outside">Outside</div><div id="host"><div id="slotted"><b id="inner">Slotted</b></div><div slot="other"><b id="otherInner">Other</b></div></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    const outside = document.getElementById('outside')
    const host = document.getElementById('host')
    const inner = document.getElementById('inner')
    const otherInner = document.getElementById('otherInner')
    const sr = host.attachShadow({ mode: 'open' })
    sr.innerHTML = '<span id="before">Before </span><slot></slot><span id="after"> After</span><slot name="other"></slot>'
    const before = sr.getElementById('before')
    const after = sr.getElementById('after')
    const sel = document.getSelection()

    // 1) Cross-shadow selection: starts in shadow #before, ends in slotted descendant #inner
    sel.setBaseAndExtent(before.firstChild, 0, inner.firstChild, 4)
    const crossInner = Sel.selectionOverlaps(sel, inner)
    const crossHost = Sel.selectionOverlaps(sel, host)
    const crossOutside = Sel.selectionOverlaps(sel, outside)

    // 2) Same-shadow selection spanning across default <slot>, NOT across slot[name="other"]
    sel.setBaseAndExtent(before.firstChild, 0, after.firstChild, 5)
    const spanInner = Sel.selectionOverlaps(sel, inner)
    const spanHost = Sel.selectionOverlaps(sel, host)
    const spanOther = Sel.selectionOverlaps(sel, otherInner)
    const spanOutside = Sel.selectionOverlaps(sel, outside)

    return { crossInner, crossHost, crossOutside, spanInner, spanHost, spanOther, spanOutside }
  })

  assert.equal(out.crossInner, true, 'cross-shadow selection ending in slotted descendant #inner must overlap #inner')
  assert.equal(out.crossHost, true, 'cross-shadow selection starting in shadow must overlap #host')
  assert.equal(out.crossOutside, false, 'cross-shadow selection must NOT overlap #outside')
  assert.equal(out.spanInner, true, 'shadow selection spanning across <slot> must overlap slotted descendant #inner')
  assert.equal(out.spanHost, true, 'shadow selection inside #host.shadowRoot must overlap #host')
  assert.equal(out.spanOther, false, 'shadow selection before slot[name="other"] must NOT overlap #otherInner')
  assert.equal(out.spanOutside, false, 'shadow selection spanning across <slot> must NOT overlap #outside')
})

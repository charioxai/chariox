// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: verify BrowserMirror2Renderer.shadowFonts() keeps the existing leading
// absent-font CSSStyleSheet instance across unchanged fonts ops (and avoids writing
// adoptedStyleSheets on empty no-ops), while updating or removing it when absent changes.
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

test('Row 1449: shadowFonts preserves the absent-font CSSStyleSheet identity across unchanged fonts ops', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())

  const page = await browser.newPage({ viewport: { width: 600, height: 400 }, deviceScaleFactor: 2 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{width:600px;height:400px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async () => ({ accepted: true }))
    await r.ready()
    const base = {
      wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1',
      css_width: 600, css_height: 400, device_scale_factor: 2,
      scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
    }
    await r.apply({
      ...base, base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false,
      nodes: [
        { id: 'n1', kind: 'document', parent: null, adopted: ['body{color:rgb(1,2,3)}'] },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'body', parent: 'n2' },
      ],
    })
    const doc = r.frame.contentDocument
    let adoptCalls = 0
    const origAdopt = r.adopt.bind(r)
    r.adopt = (...args) => { adoptCalls++; return origAdopt(...args) }

    // 1. Empty absent op when no shadow sheet exists is a no-op.
    await r.apply({ ...base, base_sequence: 1, sequence: 2, reset: false, ops: [{ op: 'fonts', id: 'n1', required: [] }] })
    const emptyNoopCalls = adoptCalls

    // 2. First non-empty absent op installs the leading shadow sheet.
    await r.apply({ ...base, base_sequence: 2, sequence: 3, reset: false, ops: [{ op: 'fonts', id: 'n1', required: [], absent: ['-apple-system', 'segoe ui'] }] })
    const firstSheet = doc.adoptedStyleSheets[0]
    const afterFirstCount = doc.adoptedStyleSheets.length
    adoptCalls = 0

    // 3. Repeated fonts op with identical absent list must keep the exact same CSSStyleSheet instance and skip adopt().
    await r.apply({ ...base, base_sequence: 3, sequence: 4, reset: false, ops: [{ op: 'fonts', id: 'n1', required: ['a'.repeat(64)], absent: ['-apple-system', 'segoe ui'] }] })
    const sameSheet = doc.adoptedStyleSheets[0] === firstSheet
    const unchangedCalls = adoptCalls

    // 4. Changed absent list replaces the leading shadow sheet while preserving the author adopted sheet.
    await r.apply({ ...base, base_sequence: 4, sequence: 5, reset: false, ops: [{ op: 'fonts', id: 'n1', required: ['a'.repeat(64)], absent: ['-apple-system', 'helvetica neue'] }] })
    const updatedSheet = doc.adoptedStyleSheets[0]
    const changedSheet = updatedSheet !== firstSheet && updatedSheet.cssRules.length === 2
    const afterChangeCount = doc.adoptedStyleSheets.length

    // 5. Clearing absent list removes the leading shadow sheet and leaves the author adopted sheet intact.
    await r.apply({ ...base, base_sequence: 5, sequence: 6, reset: false, ops: [{ op: 'fonts', id: 'n1', required: ['a'.repeat(64)] }] })
    const afterClearCount = doc.adoptedStyleSheets.length

    r.close()
    return { emptyNoopCalls, afterFirstCount, sameSheet, unchangedCalls, changedSheet, afterChangeCount, afterClearCount }
  })

  await page.close()
  assert.deepEqual(out, {
    emptyNoopCalls: 0,
    afterFirstCount: 2,
    sameSheet: true,
    unchangedCalls: 0,
    changedSheet: true,
    afterChangeCount: 2,
    afterClearCount: 1,
  })
})

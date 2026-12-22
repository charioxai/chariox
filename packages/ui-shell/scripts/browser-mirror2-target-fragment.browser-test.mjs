// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: BrowserMirror2Renderer.target() matches Blink's :target fragment
// resolution: raw id / raw HTML <a name> first, then UTF-8 percent-decoded id / HTML <a name>
// (replacing invalid UTF-8 percent sequences with U+FFFD rather than aborting decode, and skipping SVG <a>).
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

test('MP-08/MP-10 Row 1449: target() resolves raw id/HTML <a name> before UTF-8 percent-decoding and skips SVG <a>', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async () => ({ accepted: true }))
    await r.ready()
    const base = {
      wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1',
      css_width: 800, css_height: 600, device_scale_factor: 1,
      scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
    }
    await r.apply({
      ...base, base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false,
      fragment: '100%25',
      nodes: [
        { id: 'n1', kind: 'document', parent: null },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'body', parent: 'n2' },
        { id: 'n5', kind: 'element', tag: 'div', parent: 'n4', attrs: { id: '100%', 'data-who': 'decoded-id' } },
        { id: 'n6', kind: 'element', tag: 'div', parent: 'n4', attrs: { id: '100%25', 'data-who': 'raw-id' } },
        { id: 'n7', kind: 'element', tag: 'a', parent: 'n4', attrs: { name: 'mix%25a', 'data-who': 'raw-a' } },
        { id: 'n8', kind: 'element', tag: 'div', parent: 'n4', attrs: { id: 'mix%a', 'data-who': 'decoded-mix-id' } },
        { id: 'n9', kind: 'element', tag: 'div', parent: 'n4', attrs: { id: 'sp \uFFFDx', 'data-who': 'mixed-utf8' } },
        { id: 'n10', kind: 'element', tag: 'svg', ns: 'svg', parent: 'n4' },
        { id: 'n11', kind: 'element', tag: 'a', ns: 'svg', parent: 'n10', attrs: { name: 'svg-a', 'data-who': 'svg-a' } },
        { id: 'n12', kind: 'element', tag: 'a', parent: 'n4', attrs: { name: 'svg-a', 'data-who': 'html-a' } },
        { id: 'n13', kind: 'element', tag: 'div', parent: 'n4', attrs: { id: 'café', 'data-who': 'utf8-cafe' } },
        { id: 'n14', kind: 'element', tag: 'div', parent: 'n4', attrs: { id: '🚀 x', 'data-who': 'emoji-space' } },
      ],
    })
    const doc = r.frame.contentDocument
    const who = () => doc.querySelector('[chariox-target]')?.getAttribute('data-who') ?? null
    const results = { rawId: who() }
    let seq = 1
    for (const [key, fragment] of [
      ['rawAnchorBeforeDecodedId', 'mix%25a'],
      ['mixedUtf8Invalid', 'sp%20%C0x'],
      ['htmlAnchorSkipsSvg', 'svg-a'],
      ['utf8Decoded', 'caf%C3%A9'],
      ['nonBmpWithPercent', '🚀%20x'],
      ['cleared', null],
    ]) {
      await r.apply({ ...base, base_sequence: seq, sequence: ++seq, reset: false, fragment, ops: [] })
      results[key] = who()
    }
    r.close()
    return results
  })

  assert.deepEqual(out, {
    rawId: 'raw-id',
    rawAnchorBeforeDecodedId: 'raw-a',
    mixedUtf8Invalid: 'mixed-utf8',
    htmlAnchorSkipsSvg: 'html-a',
    utf8Decoded: 'utf8-cafe',
    nonBmpWithPercent: 'emoji-space',
    cleared: null,
  })
})

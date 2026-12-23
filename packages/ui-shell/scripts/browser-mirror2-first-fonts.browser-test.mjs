// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: a page opened over the previous one appears in its own fonts. Shown before they are here, its text moves when they
// come (github.com's file list, canva.com's headline, 2026-12-23); the page itself never showed it in the fallback font.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { readFile } from 'node:fs/promises'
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
// The font of the sibling test: one embedded face, no font file of the machine.
const FONT_B64 = (await readFile(src('./browser-mirror2-adopted-fonts.browser-test.mjs'), 'utf8')).match(/const FONT_B64 = '([^']+)'/)[1]
const font = { key: 'r1', resource_id: createHash('sha256').update(Buffer.from(FONT_B64, 'base64')).digest('hex'), mime_type: 'font/ttf', data_base64: FONT_B64 }
// The kernel's name for the face, as `mirror2FontDescriptor` writes it.
const face = createHash('sha256').update(JSON.stringify(['pageface', 'normal', '400', '100%', 'U+0-10FFFF'])).digest('hex')

// Opens a page whose face arrives after `fontAt` ms (never: null) and asks for the first view at once, twice as the navigation does.
async function opened(t, fontAt, required = [face]) {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 600, height: 400 } })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{width:600px;height:400px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  return page.evaluate(async ({ font, fontAt, required }) => {
    const renderer = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async () => ({ accepted: true }))
    await renderer.ready()
    renderer.requireNativeFonts(true)
    const base = {
      wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1', css_width: 600, css_height: 400, device_scale_factor: 1,
      scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
    }
    await renderer.apply({
      ...base, base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false,
      ops: [{ op: 'fonts', id: 'n1', required }],
      nodes: [
        { id: 'n1', kind: 'document', parent: null, adopted: ['@font-face{font-family:"PageFace";src:url("mr:r1") format("truetype")} p{font-family:"PageFace",sans-serif}'] },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'body', parent: 'n2' },
        { id: 'n5', kind: 'element', tag: 'p', parent: 'n4' },
        { id: 'n6', kind: 'text', parent: 'n5', text: 'the page' },
      ],
    })
    const start = performance.now()
    if (fontAt !== null) setTimeout(() => void renderer.apply({ ...base, base_sequence: 1, sequence: 2, reset: false, resources: [font], ops: [] }), fontAt)
    const ready = await renderer.readyForHandover(true), first = performance.now() - start
    const loaded = [...renderer.frame.contentDocument.fonts].map(face => face.status)
    const again = await renderer.readyForHandover(true), second = performance.now() - start - first
    renderer.close()
    return { ready, first, loaded, again, second }
  }, { font, fontAt, required })
}

test('Row 1449: a page appears once its fonts are here', async t => {
  const seen = await opened(t, 300)
  assert.deepEqual([seen.ready, seen.loaded], [true, ['loaded']], 'shown in the fallback font')
  assert.ok(seen.first >= 290 && seen.first < 700, `shown after ${seen.first} ms`)
})

test('Row 1449: a font that does not come holds the page for a second, once', async t => {
  const seen = await opened(t, null)
  assert.deepEqual([seen.ready, seen.again], [true, true])
  assert.ok(seen.first >= 900 && seen.first < 1500, `shown after ${seen.first} ms`)
  assert.ok(seen.second < 100, `the second question waited ${seen.second} ms again`)
})

test('Row 1449: a page without fonts of its own appears at once', async t => {
  const seen = await opened(t, null, [])
  assert.equal(seen.ready, true)
  assert.ok(seen.first < 200, `shown after ${seen.first} ms`)
})

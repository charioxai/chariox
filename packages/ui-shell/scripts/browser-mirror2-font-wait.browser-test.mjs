// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: a page is shown with the fonts its text uses, or after a bounded wait. The kernel sends their bytes behind the first
// packet: shown at once, nextjs.org's headings appeared in a fallback font for up to 1.1 s and then moved (12-22, 102-site run).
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
  bundle: true, format: 'iife', globalName: 'Mirror2', write: false,
})
const font = await readFile(process.env.MIRROR_LAB_FONT ?? '/usr/share/fonts/truetype/liberation/LiberationSerif-Regular.ttf')
const sha256 = value => createHash('sha256').update(value).digest('hex')
const signature = family => sha256(JSON.stringify([family, 'normal', '400', '100%', 'U+0-10FFFF']))
const bytes = { key: 'r1', resource_id: sha256(font), mime_type: 'font/ttf', data_base64: font.toString('base64') }

const packet = (sequence, documentId, rest) => ({
  wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: documentId, css_width: 800, css_height: 600, device_scale_factor: 1,
  scroll: [0, 0], focused: null, selection: null, page_wheel: false, snapshot_complete: true, tiles: [], resources: [], sequence, ...rest,
})
const reset = (sequence, documentId, text, family, required) => packet(sequence, documentId, {
  reset: true, base_sequence: null, root: 'n1',
  nodes: [
    { id: 'n1', parent: null, kind: 'document' },
    { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
    { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
    { id: 'n4', parent: 'n3', kind: 'element', tag: 'style', css: `${family ? `@font-face{font-family:${family};src:url("mr:r1") format("truetype")}` : ''}body{margin:0;font:32px ${family ? `${family},` : ''}monospace}` },
    { id: 'n5', parent: 'n2', kind: 'element', tag: 'body' },
    { id: 'n6', parent: 'n5', kind: 'element', tag: 'h1' },
    { id: 'n7', parent: 'n6', kind: 'text', text },
    { id: 'n8', parent: 'n5', kind: 'element', tag: 'p' },
    { id: 'n9', parent: 'n8', kind: 'text', text: 'The paragraph below the heading' },
  ],
  ops: [{ op: 'fonts', id: 'n1', required }],
})
const delta = (sequence, documentId, rest) => packet(sequence, documentId, { reset: false, base_sequence: sequence - 1, ops: [], ...rest })
const LONG = 'A heading long enough to take two or three lines, so another font moves all that is below it'

async function viewer(t) {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome', headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>body{margin:0}#host{width:800px;height:600px;position:relative}</style><div id="host"></div>' }) : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(async () => {
    window.r = new Mirror2.BrowserMirror2Renderer(document.getElementById('host'), async () => ({ accepted: true }))
    await r.ready(); r.requireNativeFonts(true)
    // What a person sees: the text of the frame on screen, and every layout shift of the page after it was shown.
    window.shown = () => [...document.querySelectorAll('#host iframe')].find(f => f.hasAttribute('data-mirror-visible'))?.contentDocument.querySelector('h1')?.textContent ?? null
    window.watchShifts = () => {
      const frame = r.frame, w = frame.contentWindow, entries = []; let shownAt = Infinity
      // From the second drawn frame on: nobody saw what the first one moved.
      const seen = () => { shownAt = Math.min(shownAt, w.performance.now()) }
      new MutationObserver(() => { if (frame.hasAttribute('data-mirror-visible')) w.requestAnimationFrame(() => w.requestAnimationFrame(seen)) }).observe(frame, { attributes: true })
      new w.PerformanceObserver(list => entries.push(...list.getEntries())).observe({ type: 'layout-shift', buffered: true })
      window.shifts = () => entries.filter(entry => entry.startTime >= shownAt).reduce((sum, entry) => sum + entry.value, 0)
    }
    window.usesFont = () => r.frame.contentDocument.fonts.size > 0 && [...r.frame.contentDocument.fonts].every(face => face.status === 'loaded')
  })
  const apply = value => page.evaluate(value => r.apply(value), value)
  await apply(reset(1, 'one', 'Page one', null, []))
  assert.equal(await page.evaluate(() => shown()), 'Page one', 'a page with no web font is shown at once')
  return { page, apply }
}

test('a page waits for the fonts its text uses and is shown without moving', async t => {
  const { page, apply } = await viewer(t)
  await apply(reset(2, 'two', LONG, 'Needed', [signature('needed')]))
  await page.evaluate(() => watchShifts())
  assert.equal(await page.evaluate(() => shown()), 'Page one', 'the page before stays while the font is on its way')
  await apply(delta(3, 'two', { resources: [bytes] }))
  await page.waitForFunction(text => shown() === text, LONG, { timeout: 400 })
  await page.waitForTimeout(150)
  assert.deepEqual(await page.evaluate(() => ({ font: usesFont(), shifts: shifts() })), { font: true, shifts: 0 })
})

test('a font that never comes holds the page for half a second, not longer', async t => {
  const { page, apply } = await viewer(t)
  await page.evaluate(() => { r.onEmptyPaint = () => { window.late = (window.late ?? 0) + 1 } })
  const started = Date.now()
  await apply(reset(2, 'two', LONG, 'Missing', [signature('missing')]))
  await page.waitForFunction(text => shown() === text, LONG, { timeout: 1500 })
  const waited = Date.now() - started
  assert.ok(waited >= 400 && waited < 1100, `shown after ${waited} ms`)
  assert.equal(await page.evaluate(() => window.late), 1, 'the owner is told once that the page was shown')
})

test('the kernel\'s own picture of the page stays until the copy has its fonts', async t => {
  const { page, apply } = await viewer(t)
  await page.evaluate(() => r.holdForHandover())
  await apply(reset(2, 'two', LONG, 'Needed', [signature('needed')]))
  await page.evaluate(() => { window.ready = null; void r.readyForHandover(false, true).then(value => { window.ready = value }) })
  await page.waitForTimeout(700)
  assert.equal(await page.evaluate(() => window.ready), null, 'the picture is right and the copy is not: it waits longer than an empty screen would')
  await apply(delta(3, 'two', { resources: [bytes] }))
  await page.waitForFunction(() => window.ready === true, null, { timeout: 400 })
  await page.evaluate(() => r.handover())
  assert.deepEqual(await page.evaluate(() => ({ text: shown(), font: usesFont() })), { text: LONG, font: true })
})

test('the next page ends the wait of the page it replaces', async t => {
  const { page, apply } = await viewer(t)
  await apply(reset(2, 'two', LONG, 'Missing', [signature('missing')]))
  await apply(reset(3, 'three', 'Page three', null, []))
  assert.equal(await page.evaluate(() => shown()), 'Page three')
  await page.waitForTimeout(700)
  assert.equal(await page.evaluate(() => shown()), 'Page three')
})

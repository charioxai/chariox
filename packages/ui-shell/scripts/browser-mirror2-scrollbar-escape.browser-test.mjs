// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: verify nested scrollbar/gutter selector resolution handles CSS backslash
// escapes (\&, \,, \', \[) and quoted/bracketed '&' without breaking matches() or
// dropping the enclosing parent selector.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-scrollbar.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Scroll', write: false,
})

test('Row 1449: RelationalGutter preserves escaped and quoted nested selectors without syntax churn', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())

  const page = await browser.newPage({ viewport: { width: 640, height: 400 }, deviceScaleFactor: 2 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><iframe id="f"></iframe>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    const doc = document.querySelector('#f').contentDocument
    doc.open()
    doc.write(`<!doctype html>
      <style>
        html:has(.open) {
          &.a\\&b, &.c\\,d, &.e\\'f, &.\\[\\&_svg\\]\\:bar { scrollbar-width: none; }
          [data-x="a&b"] { scrollbar-width: thin; }
        }
      </style>
      <html data-x="a&b"><body><div id="probe"></div></body></html>`)
    doc.close()

    doc.documentElement.setAttribute('data-x', 'a&b')
    doc.documentElement.classList.add('a&b')

    const gutter = Scroll.RelationalGutter.of(doc)
    const hasGutter = gutter !== null
    // Unrelated DOM mutation: if any nested selector was corrupted into invalid CSS,
    // matches() throws -> returns null -> changed() spuriously returns true on every frame.
    const unchangedOnIdle = gutter ? gutter.changed() : null

    // Toggling unrelated attribute data-x on <html> must NOT flip a rule scoped under
    // html:has(.open) [data-x="a&b"] (whose parent selector would be dropped if '&' in
    // quotes tricked nested()).
    doc.documentElement.removeAttribute('data-x')
    const changedOnUnscopedAttr = gutter ? gutter.changed() : null

    // Adding .open inside body MUST flip html:has(.open).a\&b.
    const marker = doc.createElement('span')
    marker.className = 'open'
    doc.body.appendChild(marker)
    const changedOnRealToggle = gutter ? gutter.changed() : null

    // Isolated quoted-'&' nested rule (no escaped classes in sheet): parent selector must stay attached.
    doc.open()
    doc.write(`<!doctype html><style>html:has(.open) { [data-x="a&b"] { scrollbar-width: thin; } }</style><body></body>`)
    doc.close()
    doc.documentElement.setAttribute('data-x', 'a&b')
    const quotedGutter = Scroll.RelationalGutter.of(doc)
    doc.documentElement.removeAttribute('data-x')
    const quotedUnscopedFlip = quotedGutter ? quotedGutter.changed() : null

    return { hasGutter, unchangedOnIdle, changedOnUnscopedAttr, changedOnRealToggle, quotedUnscopedFlip }
  })

  await page.close()
  assert.deepEqual(out, {
    hasGutter: true,
    unchangedOnIdle: false,
    changedOnUnscopedAttr: false,
    changedOnRealToggle: true,
    quotedUnscopedFlip: false,
  })
})

// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: verify ancestorClipRect() clips position:fixed regions against overflow
// ancestors that establish a fixed containing block via will-change, translate,
// rotate, scale, or content-visibility, while leaving plain ancestors unclipped.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-region-composite.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Composite', write: false,
})

test('Row 1449: ancestorClipRect clips fixed regions inside will-change, translate, and content-visibility ancestors', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())

  const page = await browser.newPage({ viewport: { width: 640, height: 480 }, deviceScaleFactor: 2 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}</style><iframe id="f" style="width:600px;height:440px;border:0"></iframe>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    const doc = document.querySelector('#f').contentDocument
    doc.open()
    doc.write(`<!doctype html><style>*{margin:0;box-sizing:border-box}
      .card{position:absolute;width:120px;height:60px;overflow:hidden}
      #wc{left:20px;top:20px;will-change:transform}
      #tr{left:20px;top:100px;translate:0px 0px}
      #cv{left:20px;top:180px;content-visibility:auto}
      #plain{left:20px;top:260px;position:relative}
      canvas{position:fixed;width:240px;height:140px;left:0;top:0}
      #cPlain{left:20px;top:260px}
    </style>
    <div id="wc" class="card"><canvas id="cWc"></canvas></div>
    <div id="tr" class="card"><canvas id="cTr"></canvas></div>
    <div id="cv" class="card"><canvas id="cCv"></canvas></div>
    <div id="plain" class="card"><canvas id="cPlain"></canvas></div>`)
    doc.close()

    return {
      wc: Composite.ancestorClipRect(doc.getElementById('cWc'), document) ?? null,
      tr: Composite.ancestorClipRect(doc.getElementById('cTr'), document) ?? null,
      cv: Composite.ancestorClipRect(doc.getElementById('cCv'), document) ?? null,
      plain: Composite.ancestorClipRect(doc.getElementById('cPlain'), document) ?? null,
    }
  })

  await page.close()
  assert.deepEqual(out, {
    wc: { left: 20, top: 20, right: 140, bottom: 80 },
    tr: { left: 20, top: 100, right: 140, bottom: 160 },
    cv: { left: 20, top: 180, right: 140, bottom: 240 },
    plain: null,
  })
})

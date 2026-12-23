// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: verify ancestorClipRect() stops per-document ancestor clipping at
// top-layer (:modal, :popover-open) boundaries and skips display:contents boxes,
// while still clipping through enclosing child iframes.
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

test('Row 1449: ancestorClipRect respects top-layer boundaries and display:contents across documents', async t => {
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
      #popWrap{position:absolute;left:20px;top:20px;width:60px;height:40px;overflow:hidden;transform:translate(0)}
      #pop{inset:auto;left:20px;top:20px;width:140px;height:80px;padding:0;border:0;overflow:hidden}
      #cPopFix{position:fixed;left:300px;top:20px;width:200px;height:90px}
      #cPopIn{display:block;width:200px;height:120px}
      #selfWrap{position:absolute;left:20px;top:140px;width:60px;height:40px;overflow:hidden;transform:translate(0)}
      #cSelfPop{inset:auto;left:220px;top:140px;width:160px;height:70px;padding:0;border:0}
      #outerClip{position:absolute;left:20px;top:240px;width:100px;height:50px;overflow:hidden}
      #child{display:block;width:200px;height:120px;border:0}
    </style>
    <div id="popWrap">
      <div id="pop" popover="manual">
        <canvas id="cPopFix"></canvas>
        <canvas id="cPopIn"></canvas>
      </div>
    </div>
    <div id="selfWrap"><canvas id="cSelfPop" popover="manual"></canvas></div>
    <div id="outerClip"><iframe id="child"></iframe></div>`)
    doc.close()

    doc.getElementById('pop').showPopover()
    doc.getElementById('cSelfPop').showPopover()

    const childDoc = doc.getElementById('child').contentDocument
    childDoc.open()
    childDoc.write(`<!doctype html><style>*{margin:0}
      #innerWrap{position:absolute;left:0;top:0;width:30px;height:20px;overflow:hidden;transform:translate(0)}
      #innerPop{inset:auto;left:0;top:0;width:180px;height:100px;padding:0;border:0}
      #cIframePop{position:fixed;left:0;top:0;width:180px;height:100px}
    </style>
    <div id="innerWrap"><div id="innerPop" popover="manual"><canvas id="cIframePop"></canvas></div></div>`)
    childDoc.close()
    childDoc.getElementById('innerPop').showPopover()

    return {
      popFix: Composite.ancestorClipRect(doc.getElementById('cPopFix'), document) ?? null,
      popIn: Composite.ancestorClipRect(doc.getElementById('cPopIn'), document) ?? null,
      selfPop: Composite.ancestorClipRect(doc.getElementById('cSelfPop'), document) ?? null,
      iframePop: Composite.ancestorClipRect(childDoc.getElementById('cIframePop'), document) ?? null,
    }
  })

  await page.close()
  assert.deepEqual(out, {
    popFix: null,
    popIn: { left: 20, top: 20, right: 160, bottom: 100 },
    selfPop: null,
    iframePop: { left: 20, top: 240, right: 120, bottom: 290 },
  })
})

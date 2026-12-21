// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: mirrorContentCoverage() and hasVisibleMirrorContent() pierce open
// ShadowRoots, recognize direct ShadowRoot text nodes, and respect opacity:0 on composed Shadow/slot ancestors.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-navigation.ts')],
  bundle: true, format: 'iife', globalName: 'NavMod', write: false,
})

test('MP-08/MP-10 Row 1449: mirrorContentCoverage and hasVisibleMirrorContent handle Shadow DOM roots and opacity:0 hosts', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>body{margin:0}</style>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    const withIframe = fn => {
      const f = document.createElement('iframe')
      f.style.cssText = 'position:fixed;left:0;top:0;width:800px;height:600px;border:0'
      document.body.appendChild(f)
      try { return fn(f.contentDocument) } finally { f.remove() }
    }

    // 1. Shadow-DOM-rooted app (like Reddit shreddit-app / YouTube ytd-app): full-viewport content inside open ShadowRoot.
    const coverage = withIframe(doc => {
      doc.open(); doc.write('<!doctype html><body style="margin:0"><div id="app" style="width:800px;height:600px"></div></body>'); doc.close()
      const sr = doc.getElementById('app').attachShadow({ mode: 'open' })
      sr.innerHTML = '<article style="width:800px;height:600px;background:#dde8f6;padding:20px;box-sizing:border-box"><h1>Shadow Page</h1><p>Full article content</p></article>'
      return NavMod.mirrorContentCoverage(doc)
    })

    // 2. Direct text node child of an open ShadowRoot (node.parentElement === null).
    const directShadowText = withIframe(doc => {
      doc.open(); doc.write('<!doctype html><body style="margin:0"><div id="host" style="width:300px;height:80px"></div></body>'); doc.close()
      const sr = doc.getElementById('host').attachShadow({ mode: 'open' })
      sr.appendChild(doc.createTextNode('Direct shadow headline'))
      return NavMod.hasVisibleMirrorContent(doc)
    })

    // 3. Opaque box inside an opacity:0 Shadow host must NOT count as visible content or coverage.
    const hiddenHost = withIframe(doc => {
      doc.open(); doc.write('<!doctype html><body style="margin:0"><div id="hiddenHost" style="opacity:0;width:300px;height:200px"></div></body>'); doc.close()
      const sr = doc.getElementById('hiddenHost').attachShadow({ mode: 'open' })
      sr.innerHTML = '<div style="width:300px;height:200px;background:#228833"></div>'
      return { visible: NavMod.hasVisibleMirrorContent(doc), coverage: NavMod.mirrorContentCoverage(doc) }
    })

    // 4. Shadow content past the 512-node TreeWalker prefix must be found by the viewport sample fallback.
    const pastPrefixShadow = withIframe(doc => {
      doc.open(); doc.write('<!doctype html><body style="margin:0"><div id="pad"></div><div id="lateHost" style="position:fixed;left:0;top:0;width:800px;height:600px"></div></body>'); doc.close()
      const pad = doc.getElementById('pad')
      for (let i = 0; i < 600; i++) pad.appendChild(doc.createElement('span'))
      const sr = doc.getElementById('lateHost').attachShadow({ mode: 'open' })
      sr.innerHTML = '<div style="width:800px;height:600px;background:#eef2f7">Late shadow content</div>'
      return NavMod.hasVisibleMirrorContent(doc)
    })

    return { coverage, directShadowText, hiddenHost, pastPrefixShadow }
  })

  assert.ok(out.coverage >= 0.8, `Shadow-DOM-rooted page must have real coverage, not 0 (got ${out.coverage})`)
  assert.equal(out.directShadowText, true, 'direct text node inside open ShadowRoot must count as visible content')
  assert.equal(out.hiddenHost.visible, false, 'content inside opacity:0 Shadow host must NOT count as visible content')
  assert.equal(out.hiddenHost.coverage, 0, 'content inside opacity:0 Shadow host must NOT count toward coverage')
  assert.equal(out.pastPrefixShadow, true, 'Shadow content beyond 512-node TreeWalker prefix must be detected by viewport sampling')
})

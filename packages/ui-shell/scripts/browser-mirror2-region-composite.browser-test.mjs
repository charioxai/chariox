// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: compositedSize() must not call rootRect()/getBoundingClientRect() a second time
// (or walk parent iframes for non-composited elements), and ancestorClipRect() must not read
// each enclosing iframe's getBoundingClientRect() twice.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-region-composite.ts')],
  bundle: true, format: 'iife', globalName: 'RegionComposite', write: false,
})

test('Row 1449: compositedSize and ancestorClipRect avoid redundant getBoundingClientRect calls', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({
      contentType: 'text/html',
      body: '<!doctype html><style>html,body{margin:0}#mirror{width:600px;height:400px;border:0;display:block}</style><body><iframe id="mirror" srcdoc="<!doctype html><style>html,body{margin:0}#cv{width:72px;height:72px;display:block}#vid{width:300px;height:150px;display:block}#scaled{width:100px;height:50px;transform:scale(1.5);display:block}#fr{width:240px;height:160px;border:4px solid #000;padding:6px;display:block}</style><canvas id=cv width=72 height=72></canvas><video id=vid></video><video id=scaled></video><iframe id=fr srcdoc=&quot;<!doctype html><style>html,body{margin:0}#iv{width:120px;height:80px;display:block}</style><video id=iv></video>&quot;></iframe>"></iframe></body>',
    })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    const spyRect = el => {
      let calls = 0
      const orig = el.getBoundingClientRect.bind(el)
      el.getBoundingClientRect = () => { calls++; return orig() }
      return { get: () => calls, reset: () => { calls = 0 } }
    }

    const mirrorDoc = document.getElementById('mirror').contentDocument
    const cv = mirrorDoc.getElementById('cv')
    const cvSpy = spyRect(cv)
    const cvSize = RegionComposite.compositedSize(cv, [72, 72], document)
    const cvCalls = cvSpy.get()

    const vid = mirrorDoc.getElementById('vid')
    const vidSpy = spyRect(vid)
    const vidSize = RegionComposite.compositedSize(vid, [300, 150], document)
    const vidCalls = vidSpy.get()

    const scaled = mirrorDoc.getElementById('scaled')
    const scaledSpy = spyRect(scaled)
    const scaledSize = RegionComposite.compositedSize(scaled, [100, 50], document)
    const scaledCalls = scaledSpy.get()

    const fr = mirrorDoc.getElementById('fr')
    const frSpy = spyRect(fr)
    const iv = fr.contentDocument.getElementById('iv')
    const ivSpy = spyRect(iv)
    const ivSize = RegionComposite.compositedSize(iv, [120, 80], document)
    const ivCalls = ivSpy.get()
    const frCallsInComposited = frSpy.get()

    frSpy.reset()
    const clip = RegionComposite.ancestorClipRect(iv, document)
    const frCallsInClip = frSpy.get()

    return {
      cvSize, cvCalls,
      vidSize, vidCalls,
      scaledSize, scaledCalls,
      ivSize, ivCalls, frCallsInComposited,
      clip, frCallsInClip,
    }
  })

  assert.deepEqual(out.cvSize, [72, 72])
  assert.equal(out.cvCalls, 1, `expected 1 getBoundingClientRect() for canvas compositedSize, got ${JSON.stringify(out)}`)
  assert.equal(out.vidSize, undefined)
  assert.equal(out.vidCalls, 1, `expected 1 getBoundingClientRect() for uncomposited video, got ${JSON.stringify(out)}`)
  assert.deepEqual(out.scaledSize, [150, 75])
  assert.equal(out.scaledCalls, 1, `expected 1 getBoundingClientRect() for scaled video, got ${JSON.stringify(out)}`)
  assert.equal(out.ivSize, undefined)
  assert.equal(out.ivCalls, 1, `expected 1 getBoundingClientRect() for iframe video, got ${JSON.stringify(out)}`)
  assert.equal(out.frCallsInComposited, 0, `expected 0 parent iframe rect reads in compositedSize, got ${JSON.stringify(out)}`)
  assert.ok(out.clip && Math.abs((out.clip.right - out.clip.left) - 240) < 1 && Math.abs((out.clip.bottom - out.clip.top) - 160) < 1, `expected exact iframe clip rect, got ${JSON.stringify(out.clip)}`)
  assert.equal(out.frCallsInClip, 1, `expected 1 iframe getBoundingClientRect() in ancestorClipRect, got ${JSON.stringify(out)}`)
})

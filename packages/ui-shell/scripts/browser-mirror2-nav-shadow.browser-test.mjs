// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: verify hasVisibleMirrorContent() and mirrorContentCoverage() respect
// opacity: 0 across shadow/slotted ancestors and pierce open ShadowRoot hosts.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-navigation.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Nav', write: false,
})

test('Row 1449: navigation visibility checks pierce open Shadow DOM and honour opacity: 0 ancestors', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())

  const page = await browser.newPage({ viewport: { width: 640, height: 400 }, deviceScaleFactor: 2 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}iframe{width:640px;height:400px;border:0}</style><iframe id="f"></iframe>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    const iframe = document.querySelector('#f')
    const runDoc = setup => {
      const doc = iframe.contentDocument
      doc.open()
      doc.write('<!doctype html><style>*{margin:0}html,body{width:640px;height:400px;overflow:hidden}</style><body></body>')
      doc.close()
      setup(doc)
      return {
        visible: Nav.hasVisibleMirrorContent(doc),
        coverage: Nav.mirrorContentCoverage(doc),
      }
    }

    // 1. Text/box inside an opacity: 0 shadow host must NOT count as visible content or coverage.
    const hiddenHost = runDoc(doc => {
      const host = doc.createElement('div')
      host.style.cssText = 'opacity:0;width:640px;height:400px'
      const sr = host.attachShadow({ mode: 'open' })
      sr.innerHTML = '<main style="width:640px;height:400px;background:#223344"><p style="font-size:24px;color:#fff">Hidden shadow headline</p></main>'
      doc.body.appendChild(host)
    })

    // 2. Light-DOM text slotted into an opacity: 0 wrapper inside a shadow root must NOT count as visible.
    const hiddenSlot = runDoc(doc => {
      const host = doc.createElement('div')
      host.style.cssText = 'width:640px;height:400px'
      const sr = host.attachShadow({ mode: 'open' })
      sr.innerHTML = '<div style="opacity:0;width:640px;height:400px"><slot></slot></div>'
      const p = doc.createElement('p')
      p.style.cssText = 'font-size:24px;color:#111'
      p.textContent = 'Slotted hidden text'
      host.appendChild(p)
      doc.body.appendChild(host)
    })

    // 3. Full-viewport opacity: 0 light-DOM overlay must NOT register coverage.
    const hiddenOverlay = runDoc(doc => {
      const div = doc.createElement('div')
      div.style.cssText = 'position:fixed;inset:0;background:#112233;opacity:0'
      div.textContent = 'Fade-in overlay'
      doc.body.appendChild(div)
    })

    // 4. Visible Shadow-DOM app shell (transparent host, opaque/text shadow content) MUST register real coverage.
    const visibleShadowApp = runDoc(doc => {
      const app = doc.createElement('div')
      app.style.cssText = 'width:640px;height:400px'
      const sr = app.attachShadow({ mode: 'open' })
      sr.innerHTML = '<main style="width:640px;height:400px;background:#e8eef5"><h1 style="font-size:24px">Visible Shadow App</h1></main>'
      doc.body.appendChild(app)
    })

    // 5. Shadow host with its own opaque background and transparent shadow child MUST still register coverage.
    const opaqueHost = runDoc(doc => {
      const host = doc.createElement('div')
      host.style.cssText = 'width:640px;height:400px;background:#334455'
      const sr = host.attachShadow({ mode: 'open' })
      sr.innerHTML = '<div style="width:640px;height:400px"></div>'
      doc.body.appendChild(host)
    })

    // 6. Visible Shadow DOM app after >512 empty prefix nodes exercises the viewport-sampling fallback.
    const lateShadowApp = runDoc(doc => {
      for (let i = 0; i < 530; i += 1) doc.body.appendChild(doc.createElement('span'))
      const app = doc.createElement('div')
      app.style.cssText = 'position:fixed;inset:0'
      const sr = app.attachShadow({ mode: 'open' })
      sr.innerHTML = '<section style="width:640px;height:400px;background:#ddeeff"><p>Late shadow content</p></section>'
      doc.body.appendChild(app)
    })

    return { hiddenHost, hiddenSlot, hiddenOverlay, visibleShadowApp, opaqueHost, lateShadowApp }
  })

  await page.close()
  assert.equal(out.hiddenHost.visible, false, 'opacity: 0 shadow host must not mark document visible')
  assert.equal(out.hiddenHost.coverage, 0, 'opacity: 0 shadow host must have 0 coverage')
  assert.equal(out.hiddenSlot.visible, false, 'slotted element inside opacity: 0 shadow wrapper must not mark document visible')
  assert.equal(out.hiddenSlot.coverage, 0, 'slotted element inside opacity: 0 shadow wrapper must have 0 coverage')
  assert.equal(out.hiddenOverlay.visible, false, 'opacity: 0 light-DOM overlay must not mark document visible')
  assert.equal(out.hiddenOverlay.coverage, 0, 'opacity: 0 light-DOM overlay must have 0 coverage')
  assert.equal(out.visibleShadowApp.visible, true, 'visible Shadow DOM app must mark document visible')
  assert.ok(out.visibleShadowApp.coverage >= 0.8, `visible Shadow DOM app must report coverage >= 0.8 (got ${out.visibleShadowApp.coverage})`)
  assert.equal(out.opaqueHost.visible, true, 'opaque shadow host must mark document visible')
  assert.ok(out.opaqueHost.coverage >= 0.8, `opaque shadow host must report coverage >= 0.8 (got ${out.opaqueHost.coverage})`)
  assert.equal(out.lateShadowApp.visible, true, 'Shadow DOM app beyond 512 prefix nodes must still mark document visible')
  assert.ok(out.lateShadowApp.coverage >= 0.8, `late Shadow DOM app must report coverage >= 0.8 (got ${out.lateShadowApp.coverage})`)
})

// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: subject() in browser-mirror2-scrollbar.ts normalizes universal
// `::-webkit-scrollbar`, combinator-preceded `.dark > ::-webkit-scrollbar`, and pseudo-class-suffixed
// `body::-webkit-scrollbar:vertical` selectors into valid matchable element selectors so custom-property
// cache keys, body skin precedence, and RelationalGutter stay accurate.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-scrollbar.ts')],
  bundle: true, format: 'iife', globalName: 'MirrorScrollbar', write: false,
})

test('MP-08/MP-10 Row 1449: scrollbar subject() handles universal, combinator, and :vertical ::-webkit-scrollbar selectors', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><div>ok</div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    const mkDoc = css => {
      const iframe = document.createElement('iframe')
      iframe.style.cssText = 'width:400px;height:300px;border:0'
      document.body.append(iframe)
      const doc = iframe.contentDocument
      doc.open()
      doc.write(`<!doctype html><head><style data-chariox-native-scrollbar></style><style>${css}</style></head><body><div id="content">hi</div></body>`)
      doc.close()
      const own = doc.head.querySelector('style[data-chariox-native-scrollbar]')
      own.textContent = MirrorScrollbar.nativeScrollbarStyle('none')
      return { iframe, doc, own }
    }

    // 1. Universal ::-webkit-scrollbar with var(--sb-w): updating --sb-w (sheetsChanged=false) must update gutter width.
    const d1 = mkDoc('html { scrollbar-gutter: stable; --sb-w: 12px; } ::-webkit-scrollbar { width: var(--sb-w); }')
    MirrorScrollbar.syncNativeScrollbarGutter(d1.doc, true, d1.iframe)
    const w1Before = d1.own.textContent
    d1.doc.documentElement.style.setProperty('--sb-w', '20px')
    MirrorScrollbar.syncNativeScrollbarGutter(d1.doc, false, d1.iframe)
    const w1After = d1.own.textContent
    d1.iframe.remove()

    // 2. Universal ::-webkit-scrollbar { background: transparent } on body overrides html::-webkit-scrollbar { display: none }.
    const d2 = mkDoc('html::-webkit-scrollbar { display: none; } ::-webkit-scrollbar { background: transparent; }')
    MirrorScrollbar.syncNativeScrollbarGutter(d2.doc, true, d2.iframe)
    const hidden2 = MirrorScrollbar.hiddenViewportScrollbars(d2.doc)
    d2.iframe.remove()

    // 3. Pseudo-class-suffixed body::-webkit-scrollbar:vertical activates body skin rule (overriding html display:none)
    // and produces a valid matchable selector in RelationalGutter (`body:has(.slim)::-webkit-scrollbar:vertical`).
    const d3 = mkDoc('html::-webkit-scrollbar { display: none; } body::-webkit-scrollbar:vertical { background: transparent; } body:has(.slim)::-webkit-scrollbar:vertical { width: 10px; }')
    MirrorScrollbar.syncNativeScrollbarGutter(d3.doc, true, d3.iframe)
    const hidden3 = MirrorScrollbar.hiddenViewportScrollbars(d3.doc)
    const rel3 = MirrorScrollbar.RelationalGutter.of(d3.doc)
    const rel3Stable = rel3 ? rel3.changed() : null
    d3.doc.getElementById('content').classList.add('slim')
    const rel3AfterAdd = rel3 ? rel3.changed() : null
    d3.iframe.remove()

    // 4. Combinator-preceded :has(.compact) > ::-webkit-scrollbar in RelationalGutter must NOT report changed() when DOM is unchanged.
    const d4 = mkDoc('html:has(.compact) > ::-webkit-scrollbar { width: 8px; }')
    const rel = MirrorScrollbar.RelationalGutter.of(d4.doc)
    const relStable = rel ? rel.changed() : null
    d4.doc.body.classList.add('compact')
    const relAfterAdd = rel ? rel.changed() : null
    d4.iframe.remove()

    return {
      w1BeforeHas12: w1Before.includes('width:12px'),
      w1AfterHas20: w1After.includes('width:20px'),
      hidden2,
      hidden3,
      rel3Stable,
      rel3AfterAdd,
      relStable,
      relAfterAdd,
    }
  })

  assert.equal(out.w1BeforeHas12, true, 'initial universal ::-webkit-scrollbar var(--sb-w)=12px should apply')
  assert.equal(out.w1AfterHas20, true, 'updating --sb-w to 20px with sheetsChanged=false must update gutter')
  assert.deepEqual(out.hidden2, { x: false, y: false }, 'universal ::-webkit-scrollbar body skin must override html display:none')
  assert.deepEqual(out.hidden3, { x: false, y: false }, 'body::-webkit-scrollbar:vertical must match body in hasActiveBodySkinRule')
  assert.equal(out.rel3Stable, false, 'RelationalGutter on body:has(.slim)::-webkit-scrollbar:vertical must be stable before DOM changes')
  assert.equal(out.rel3AfterAdd, true, 'RelationalGutter on body:has(.slim)::-webkit-scrollbar:vertical must flip when .slim is added')
  assert.equal(out.relStable, false, 'RelationalGutter on html:has(.compact) > ::-webkit-scrollbar must be stable before DOM changes')
  assert.equal(out.relAfterAdd, true, 'RelationalGutter on html:has(.compact) > ::-webkit-scrollbar must flip when .compact is added')
})

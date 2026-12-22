// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: syncNativeScrollbarGutter() must evaluate cached ::-webkit-scrollbar skin rules
// instead of re-walking every CSSRule and calling matchMedia() on every @media rule in every
// stylesheet (live staging github.com V8 CPU profile: 7.6% CPU in hasActiveBodySkinRule/matchMedia).
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-scrollbar.ts')],
  bundle: true, format: 'iife', globalName: 'Mirror2Scrollbar', write: false,
})

test('Row 1449: syncNativeScrollbarGutter skips full-stylesheet matchMedia walks when checking body scrollbar skin and preserves all media/supports/nested/disabled semantics', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><body><iframe id="f"></iframe></body>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    const setupDoc = (cssList) => {
      const frame = document.createElement('iframe')
      document.body.append(frame)
      const doc = frame.contentDocument
      const own = doc.createElement('style')
      own.setAttribute('data-chariox-native-scrollbar', '')
      own.textContent = Mirror2Scrollbar.nativeScrollbarStyle('none')
      doc.head.append(own)
      const sheets = cssList.map(text => {
        const s = doc.createElement('style')
        s.textContent = text
        doc.head.append(s)
        return s
      })
      return { frame, doc, win: frame.contentWindow, sheets }
    }

    // 1) 120 unrelated @media rules + non-body ::-webkit-scrollbar skin (GitHub pattern)
    const manyMedia = Array.from({ length: 120 }, (_, i) => `@media (min-width: ${i + 1}px) { .card-${i} { color: red } }`).join('\n')
    const s1 = setupDoc([`${manyMedia}\n.panel::-webkit-scrollbar { width: 8px }\nhtml::-webkit-scrollbar { display: none }`])
    let matchMediaCalls = 0
    const origMM = s1.win.matchMedia.bind(s1.win)
    s1.win.matchMedia = (q) => { matchMediaCalls++; return origMM(q) }
    Mirror2Scrollbar.syncNativeScrollbarGutter(s1.doc, true)
    const hidden1 = Mirror2Scrollbar.hiddenViewportScrollbars(s1.doc)
    // Trigger a second gutter evaluation (sheetsChanged = false, root class flip)
    s1.doc.documentElement.className = 'scrolled'
    Mirror2Scrollbar.syncNativeScrollbarGutter(s1.doc, false)
    const callsAfterNonBody = matchMediaCalls
    s1.frame.remove()

    // 2) Inactive @media wrapping body::-webkit-scrollbar -> html display:none wins (hidden=true)
    const s2 = setupDoc([
      'html::-webkit-scrollbar { display: none }',
      '@media (min-width: 99999px) { body::-webkit-scrollbar { background: red } }',
    ])
    Mirror2Scrollbar.syncNativeScrollbarGutter(s2.doc, true)
    const hiddenInactiveMedia = Mirror2Scrollbar.hiddenViewportScrollbars(s2.doc)
    s2.frame.remove()

    // 3) Active @media wrapping body::-webkit-scrollbar -> body skin wins over html display:none (hidden=false)
    const s3 = setupDoc([
      'html::-webkit-scrollbar { display: none }',
      '@media (min-width: 100px) { body::-webkit-scrollbar { background: red } }',
    ])
    Mirror2Scrollbar.syncNativeScrollbarGutter(s3.doc, true)
    const hiddenActiveMedia = Mirror2Scrollbar.hiddenViewportScrollbars(s3.doc)
    s3.frame.remove()

    // 4) @supports active vs inactive
    const s4a = setupDoc([
      'html::-webkit-scrollbar { display: none }',
      '@supports (display: grid) { body::-webkit-scrollbar { background: red } }',
    ])
    Mirror2Scrollbar.syncNativeScrollbarGutter(s4a.doc, true)
    const hiddenActiveSupports = Mirror2Scrollbar.hiddenViewportScrollbars(s4a.doc)
    s4a.frame.remove()

    const s4b = setupDoc([
      'html::-webkit-scrollbar { display: none }',
      '@supports (not-a-real-prop: 1) { body::-webkit-scrollbar { background: red } }',
    ])
    Mirror2Scrollbar.syncNativeScrollbarGutter(s4b.doc, true)
    const hiddenInactiveSupports = Mirror2Scrollbar.hiddenViewportScrollbars(s4b.doc)
    s4b.frame.remove()

    // 5) Nested body { &::-webkit-scrollbar { ... } } inside active @media
    const s5 = setupDoc([
      'html::-webkit-scrollbar { display: none }',
      '@media (min-width: 100px) { body { &::-webkit-scrollbar { background: red } } }',
    ])
    Mirror2Scrollbar.syncNativeScrollbarGutter(s5.doc, true)
    const hiddenNested = Mirror2Scrollbar.hiddenViewportScrollbars(s5.doc)
    s5.frame.remove()

    // 6) Disabled sheet containing body::-webkit-scrollbar -> ignored (html display:none wins)
    const s6 = setupDoc([
      'html::-webkit-scrollbar { display: none }',
      'body::-webkit-scrollbar { background: red }',
    ])
    s6.sheets[1].sheet.disabled = true
    Mirror2Scrollbar.syncNativeScrollbarGutter(s6.doc, true)
    const hiddenDisabledSheet = Mirror2Scrollbar.hiddenViewportScrollbars(s6.doc)
    s6.frame.remove()

    // 7) @container (non-@supports condition rule) -> ignored (html display:none wins)
    const s7 = setupDoc([
      'html::-webkit-scrollbar { display: none }',
      '@container (min-width: 1px) { body::-webkit-scrollbar { background: red } }',
    ])
    Mirror2Scrollbar.syncNativeScrollbarGutter(s7.doc, true)
    const hiddenContainerRule = Mirror2Scrollbar.hiddenViewportScrollbars(s7.doc)
    s7.frame.remove()

    return {
      callsAfterNonBody,
      hidden1,
      hiddenInactiveMedia,
      hiddenActiveMedia,
      hiddenActiveSupports,
      hiddenInactiveSupports,
      hiddenNested,
      hiddenDisabledSheet,
      hiddenContainerRule,
    }
  })

  assert.equal(out.callsAfterNonBody, 0, `expected 0 matchMedia calls for unrelated @media rules, got ${JSON.stringify(out)}`)
  assert.deepEqual(out.hidden1, { x: true, y: true })
  assert.deepEqual(out.hiddenInactiveMedia, { x: true, y: true })
  assert.deepEqual(out.hiddenActiveMedia, { x: false, y: false })
  assert.deepEqual(out.hiddenActiveSupports, { x: false, y: false })
  assert.deepEqual(out.hiddenInactiveSupports, { x: true, y: true })
  assert.deepEqual(out.hiddenNested, { x: false, y: false })
  assert.deepEqual(out.hiddenDisabledSheet, { x: true, y: true })
  assert.deepEqual(out.hiddenContainerRule, { x: true, y: true })
})

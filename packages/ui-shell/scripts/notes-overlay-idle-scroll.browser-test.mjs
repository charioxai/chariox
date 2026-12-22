// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: mountNotesOverlay() must not spin per-frame rAF loops or run synchronous
// document.elementFromPoint() hit-tests on wheel/scroll/pointermove, non-iframe mirror DOM
// mutations, or notifyNoteSelectionChanged() when no note bubble/composer/live state is active,
// while still hooking dynamically added iframes and retiring active bubbles immediately.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  stdin: {
    contents: `
      export { mountNotesOverlay } from './overlay.tsx'
      export { registerNoteSurface, notifyNoteSelectionChanged } from './registry.ts'
      export { noteComposer } from './composer-store.ts'
    `,
    resolveDir: src('../src/notes'),
    loader: 'ts',
  },
  alias: {
    '@chariox/kernel-transport': src('../../kernel-transport/src'),
    '@chariox/kernel-client': src('../../kernel-client/src'),
    '@chariox/terminal-domain': src('../../terminal-domain/src'),
  },
  bundle: true,
  format: 'iife',
  globalName: 'NotesTest',
  jsx: 'automatic',
  write: false,
})

test('Row 1449: idle NotesOverlay skips rAF watch loop and elementFromPoint during scroll/mutations, while hooking new iframes and retiring active selection bubbles', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>html,body{margin:0;padding:0}#pane{width:768px;height:560px;position:relative}#pane iframe{width:768px;height:560px;border:0}</style><body><div id="pane" class="kernel-browser-layer"><iframe id="f1" srcdoc="<!doctype html><body><div id=box>hello</div></body>"></iframe></div></body>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.waitForFunction(() => document.getElementById('f1')?.contentDocument?.getElementById('box') != null)
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const pane = document.getElementById('pane')
    const f1 = document.getElementById('f1')
    let surfaceHasSelection = false
    let captureResponse = { event: 'selection_changed', selection: null }

    const fakeClient = {
      localDaemonProtocolVersion: 1024,
      send: async () => ({ Notes: { result: captureResponse } }),
    }
    const unregister = NotesTest.registerNoteSurface(pane, () => ({
      client: fakeClient,
      window: { kind: 'kernel_browser', tab_id: 't1', generation: 1 },
      page: { width: 768, height: 560 },
      rendered: { x: 0, y: 0, width: 768, height: 560 },
      hasSelection: surfaceHasSelection,
    }))

    const unmount = NotesTest.mountNotesOverlay({
      client: () => fakeClient,
      binding: () => 'b1',
      attach: async () => {},
    })

    // Let initial mount + initial poll settle cleanly
    await new Promise(r => setTimeout(r, 120))

    // Phase 1: Idle scroll, pointermove, non-iframe mirror DOM mutations, and notifyNoteSelectionChanged()
    // must trigger 0 elementFromPoint() hit-tests and 0 NotesOverlay rAF spins.
    let idleEfpCalls = 0
    let idleRafCalls = 0
    const origEfp = document.elementFromPoint.bind(document)
    const origRaf = window.requestAnimationFrame.bind(window)
    document.elementFromPoint = (x, y) => { idleEfpCalls++; return origEfp(x, y) }
    window.requestAnimationFrame = cb => { idleRafCalls++; return origRaf(cb) }

    const innerBox = f1.contentDocument.getElementById('box')
    for (let i = 0; i < 15; i++) {
      window.dispatchEvent(new WheelEvent('wheel', { deltaY: 16, bubbles: true }))
      window.dispatchEvent(new Event('scroll', { bubbles: true }))
      window.dispatchEvent(new PointerEvent('pointermove', { clientX: 100 + i, clientY: 100, bubbles: true }))
      const span = f1.contentDocument.createElement('span')
      span.textContent = String(i)
      innerBox.appendChild(span)
      if (i % 3 === 0) NotesTest.notifyNoteSelectionChanged()
      await new Promise(r => setTimeout(r, 15))
    }
    await new Promise(r => setTimeout(r, 80))

    const phase1 = { idleEfpCalls, idleRafCalls }

    // Restore spies for Phase 2 & 3
    document.elementFromPoint = origEfp
    window.requestAnimationFrame = origRaf

    // Phase 2: Dynamically adding a new iframe must still hook it so selectionchange clears an active bubble.
    const f2 = document.createElement('iframe')
    f2.id = 'f2'
    f2.srcdoc = '<!doctype html><body><p id="p2">new frame text</p></body>'
    pane.appendChild(f2)
    await new Promise(r => { f2.addEventListener('load', () => r(), { once: true }) })
    await new Promise(r => origRaf(() => origRaf(r)))

    // Activate a real selection bubble via the 1s poll (wait up to 1.3s for bubble button)
    surfaceHasSelection = true
    captureResponse = {
      event: 'selection_changed',
      selection: {
        anchor: {
          url: 'https://example.com/',
          document_id: 'd1',
          hint: 'h1',
          quote: { exact: 'hello', prefix: '', suffix: '' },
          window: { kind: 'kernel_browser', tab_id: 't1', generation: 1 },
        },
        box_css: { x: 20, y: 80, width: 100, height: 20 },
      },
    }
    let bubbleAppeared = false
    for (let i = 0; i < 40; i++) {
      if (document.querySelector('.notes-bubble')) { bubbleAppeared = true; break }
      await new Promise(r => setTimeout(r, 40))
    }

    // Now flip surfaceHasSelection -> false and notify: active bubble MUST retire immediately via syncSelection!
    surfaceHasSelection = false
    NotesTest.notifyNoteSelectionChanged()
    const bubbleAfterNotify = Boolean(document.querySelector('.notes-bubble'))

    // Re-show bubble and verify selectionchange inside the dynamically added f2 retires it too!
    surfaceHasSelection = true
    let bubbleReappeared = false
    for (let i = 0; i < 40; i++) {
      if (document.querySelector('.notes-bubble')) { bubbleReappeared = true; break }
      await new Promise(r => setTimeout(r, 40))
    }
    f2.contentDocument.dispatchEvent(new Event('selectionchange'))
    const bubbleAfterF2Clear = Boolean(document.querySelector('.notes-bubble'))

    unmount?.()
    unregister()
    return {
      phase1,
      bubbleAppeared,
      bubbleAfterNotify,
      bubbleReappeared,
      bubbleAfterF2Clear,
    }
  })

  assert.equal(out.phase1.idleEfpCalls, 0, `expected 0 elementFromPoint calls during idle scroll/mutations/notify, got ${JSON.stringify(out.phase1)}`)
  assert.equal(out.phase1.idleRafCalls, 0, `expected 0 rAF watch frames during idle scroll/mutations, got ${JSON.stringify(out.phase1)}`)
  assert.equal(out.bubbleAppeared, true, `expected active selection bubble to render`)
  assert.equal(out.bubbleAfterNotify, false, `expected notifyNoteSelectionChanged() to retire active bubble immediately`)
  assert.equal(out.bubbleReappeared, true, `expected selection bubble to reappear`)
  assert.equal(out.bubbleAfterF2Clear, false, `expected dynamically added iframe selectionchange listener to retire active bubble`)
})

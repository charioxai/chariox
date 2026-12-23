// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: non-stylesheet children ops on <body> or containers with a sibling
// <style> and CSS image/font resource arrivals must not trigger full-document scrollbar-gutter
// stylesheet rescans and double style-sheet disable/re-enable recalcs during scroll, while real
// <style>/<link>/<iframe> additions, removals, and reorders still sync the gutter.
import assert from 'node:assert/strict'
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

test('Row 1449: mirror2 skips scrollbar-gutter stylesheet rescans on non-sheet body/container children ops and resource arrivals while still syncing real style/frame changes', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>html,body{margin:0;padding:0}#host{width:800px;height:600px}#host iframe{width:800px;height:600px;border:0}</style><body><div id="host"></div></body>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const pngBytes = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPj/HwADBwIAMCbHYQAAAABJRU5ErkJggg=='
    const raw = Uint8Array.from(atob(pngBytes), ch => ch.charCodeAt(0))
    const digest = [...new Uint8Array(await crypto.subtle.digest('SHA-256', raw))].map(b => b.toString(16).padStart(2, '0')).join('')

    const host = document.getElementById('host')
    const renderer = new Mirror2.BrowserMirror2Renderer(host, async () => ({ accepted: true }))
    await renderer.ready()

    const basePacket = {
      wire: 2,
      subscription_id: 's1',
      tab_id: 't1',
      generation: 1,
      document_id: 'doc-gutter',
      css_width: 800,
      css_height: 600,
      device_scale_factor: 1,
      scroll: [0, 0],
      focused: null,
      selection: null,
      tiles: [],
      page_wheel: false,
    }

    // Initial page with a custom scrollbar rule (so syncNativeScrollbarGutter hits the expensive
    // style.sheet.disabled = true -> getComputedStyle -> false path whenever sheetsChanged is true)
    // and a background-image CSS resource placeholder mr:r1.
    await renderer.apply({
      ...basePacket,
      reset: true,
      snapshot_complete: true,
      root: 'n1',
      sequence: 1,
      base_sequence: null,
      resources: [],
      nodes: [
        { id: 'n1', parent: null, kind: 'document' },
        { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
        { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
        { id: 'n4', parent: 'n3', kind: 'element', tag: 'style', css: 'html::-webkit-scrollbar{width:8px}.hero{background-image:url("mr:r1")}' },
        { id: 'n5', parent: 'n2', kind: 'element', tag: 'body' },
        { id: 'n6', parent: 'n5', kind: 'element', tag: 'div', attrs: { id: 'app' } },
        { id: 'n7', parent: 'n6', kind: 'element', tag: 'style', css: '.card{color:red}' },
        { id: 'n8', parent: 'n6', kind: 'element', tag: 'div', attrs: { class: 'card' } },
      ],
    })

    // Spy on the mirror's native-scrollbar <style> sheet.disabled toggles and doc.defaultView.getComputedStyle
    const doc = renderer.frame.contentDocument
    const sbStyle = doc.head.querySelector('style[data-chariox-native-scrollbar]')
    let disabledToggles = 0
    const sheetProtoDesc = Object.getOwnPropertyDescriptor(StyleSheet.prototype, 'disabled')
    Object.defineProperty(sbStyle.sheet, 'disabled', {
      get() { return sheetProtoDesc.get.call(this) },
      set(v) { if (v === true) disabledToggles++; return sheetProtoDesc.set.call(this, v) },
      configurable: true,
    })

    let seq = 1
    // 1) Mutate <body> children by adding/removing an ordinary <div> (scroll sentinel / tooltip)
    await renderer.apply({
      ...basePacket,
      reset: false,
      sequence: ++seq,
      base_sequence: seq - 1,
      resources: [],
      ops: [{
        op: 'children',
        id: 'n5',
        children: ['n6', 'n9'],
        nodes: [{ id: 'n9', parent: 'n5', kind: 'element', tag: 'div', attrs: { class: 'toast' } }],
      }],
    })
    // 2) Mutate <div id="app"> children (which has a sibling <style> n7) by adding a non-style <div>
    await renderer.apply({
      ...basePacket,
      reset: false,
      sequence: ++seq,
      base_sequence: seq - 1,
      resources: [],
      ops: [{
        op: 'children',
        id: 'n6',
        children: ['n7', 'n8', 'n10'],
        nodes: [{ id: 'n10', parent: 'n6', kind: 'element', tag: 'div', attrs: { class: 'card' } }],
      }],
    })
    // 3) Deliver CSS resource r1 (referenced in head <style> n4)
    await renderer.apply({
      ...basePacket,
      reset: false,
      sequence: ++seq,
      base_sequence: seq - 1,
      resources: [{ key: 'r1', resource_id: digest, mime_type: 'image/png', data_base64: pngBytes }],
      ops: [],
    })
    // 4) Remove ordinary <div> n9 from <body>
    await renderer.apply({
      ...basePacket,
      reset: false,
      sequence: ++seq,
      base_sequence: seq - 1,
      resources: [],
      ops: [{ op: 'children', id: 'n5', children: ['n6'], nodes: [] }],
    })

    const togglesDuringNonSheetOps = disabledToggles

    // 5) Real <style> added to <body> with scrollbar-gutter: stable MUST still trigger gutter sync!
    await renderer.apply({
      ...basePacket,
      reset: false,
      sequence: ++seq,
      base_sequence: seq - 1,
      resources: [],
      ops: [{
        op: 'children',
        id: 'n5',
        children: ['n6', 'n11'],
        nodes: [{ id: 'n11', parent: 'n5', kind: 'element', tag: 'style', css: 'html{scrollbar-gutter:stable;scrollbar-width:thin}' }],
      }],
    })
    const togglesAfterAddStyle = disabledToggles
    const cssAfterAddStyle = sbStyle.textContent

    // 6) Removing that <style> from <body> MUST revert the gutter back to none!
    await renderer.apply({
      ...basePacket,
      reset: false,
      sequence: ++seq,
      base_sequence: seq - 1,
      resources: [],
      ops: [{ op: 'children', id: 'n5', children: ['n6'], nodes: [] }],
    })
    const cssAfterRemoveStyle = sbStyle.textContent

    // 7) Reordering two <style> elements in <body> MUST sync the gutter (cascade order flipped)!
    await renderer.apply({
      ...basePacket,
      reset: false,
      sequence: ++seq,
      base_sequence: seq - 1,
      resources: [],
      ops: [{
        op: 'children',
        id: 'n5',
        children: ['n6', 'n12', 'n13'],
        nodes: [
          { id: 'n12', parent: 'n5', kind: 'element', tag: 'style', css: 'html{scrollbar-gutter:stable;scrollbar-width:thin}' },
          { id: 'n13', parent: 'n5', kind: 'element', tag: 'style', css: 'html{scrollbar-gutter:auto}' },
        ],
      }],
    })
    const hasThinBeforeReorder = sbStyle.textContent.includes('width:10px!important')
    await renderer.apply({
      ...basePacket,
      reset: false,
      sequence: ++seq,
      base_sequence: seq - 1,
      resources: [],
      ops: [{ op: 'children', id: 'n5', children: ['n6', 'n13', 'n12'], nodes: [] }],
    })
    const hasThinAfterReorder = sbStyle.textContent.includes('width:10px!important')

    renderer.close()
    return {
      togglesDuringNonSheetOps,
      togglesAfterAddStyle,
      hasThinAfterAdd: cssAfterAddStyle.includes('width:10px!important'),
      revertedAfterRemove: !cssAfterRemoveStyle.includes('width:10px!important'),
      hasThinBeforeReorder,
      hasThinAfterReorder,
    }
  })

  assert.equal(out.togglesDuringNonSheetOps, 0, `expected 0 scrollbar-sheet disable/recalc toggles during non-sheet body/container children ops and resource arrivals, got ${JSON.stringify(out)}`)
  assert.ok(out.togglesAfterAddStyle >= 1, `expected real <style> addition to sync scrollbar gutter, got ${JSON.stringify(out)}`)
  assert.equal(out.hasThinAfterAdd, true, `expected scrollbar-gutter:stable + scrollbar-width:thin to apply 10px gutter`)
  assert.equal(out.revertedAfterRemove, true, `expected removing the <style> element to revert the gutter`)
  assert.equal(out.hasThinBeforeReorder, false, `expected later scrollbar-gutter:auto to override thin before reorder`)
  assert.equal(out.hasThinAfterReorder, true, `expected reordering <style> elements to re-sync scrollbar gutter`)
})

test('Row 1449: mirror2 keeps relational :has() gutter background, color-scheme, and direction synchronized on ordinary child changes without rescans on unrelated children', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>html,body{margin:0;padding:0}#host{width:800px;height:600px}#host iframe{width:800px;height:600px;border:0}</style><body><div id="host"></div></body>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const host = document.getElementById('host')
    const renderer = new Mirror2.BrowserMirror2Renderer(host, async () => ({ accepted: true }))
    await renderer.ready()

    const basePacket = {
      wire: 2,
      subscription_id: 's1',
      tab_id: 't1',
      generation: 1,
      document_id: 'doc-gutter-has-bg',
      css_width: 800,
      css_height: 600,
      device_scale_factor: 1,
      scroll: [0, 0],
      focused: null,
      selection: null,
      tiles: [],
      page_wheel: false,
    }

    await renderer.apply({
      ...basePacket,
      reset: true,
      snapshot_complete: true,
      root: 'n1',
      sequence: 1,
      base_sequence: null,
      resources: [],
      nodes: [
        { id: 'n1', parent: null, kind: 'document' },
        { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
        { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
        { id: 'n4', parent: 'n3', kind: 'element', tag: 'style', css: 'html{scrollbar-gutter:stable;scrollbar-width:thin;background:white;color-scheme:light;direction:ltr} html:has(.overlay){background:black;color-scheme:dark;direction:rtl}' },
        { id: 'n5', parent: 'n2', kind: 'element', tag: 'body' },
        { id: 'n6', parent: 'n5', kind: 'element', tag: 'div', attrs: { id: 'app' } },
      ],
    })

    const frame = renderer.frame
    const doc = frame.contentDocument
    const sbStyle = doc.head.querySelector('style[data-chariox-native-scrollbar]')
    let disabledToggles = 0
    const sheetProtoDesc = Object.getOwnPropertyDescriptor(StyleSheet.prototype, 'disabled')
    Object.defineProperty(sbStyle.sheet, 'disabled', {
      get() { return sheetProtoDesc.get.call(this) },
      set(v) { if (v === true) disabledToggles++; return sheetProtoDesc.set.call(this, v) },
      configurable: true,
    })

    const initial = { bg: frame.style.backgroundImage, scheme: frame.style.colorScheme, pos: frame.style.backgroundPosition }

    // Unrelated child addition should not trigger a scrollbar-sheet disable/recalc
    await renderer.apply({
      ...basePacket,
      reset: false,
      sequence: 2,
      base_sequence: 1,
      resources: [],
      ops: [{
        op: 'children',
        id: 'n5',
        children: ['n6', 'n7'],
        nodes: [{ id: 'n7', parent: 'n5', kind: 'element', tag: 'div', attrs: { class: 'unrelated' } }],
      }],
    })
    const togglesOnUnrelated = disabledToggles

    // Adding ordinary div.overlay must synchronize iframe gutter background, color-scheme, and direction
    await renderer.apply({
      ...basePacket,
      reset: false,
      sequence: 3,
      base_sequence: 2,
      resources: [],
      ops: [{
        op: 'children',
        id: 'n5',
        children: ['n6', 'n7', 'n8'],
        nodes: [{ id: 'n8', parent: 'n5', kind: 'element', tag: 'div', attrs: { class: 'overlay' } }],
      }],
    })
    const withOverlay = { bg: frame.style.backgroundImage, scheme: frame.style.colorScheme, pos: frame.style.backgroundPosition }

    // Removing div.overlay must revert iframe gutter background, color-scheme, and direction
    await renderer.apply({
      ...basePacket,
      reset: false,
      sequence: 4,
      base_sequence: 3,
      resources: [],
      ops: [{ op: 'children', id: 'n5', children: ['n6', 'n7'], nodes: [] }],
    })
    const afterRemove = { bg: frame.style.backgroundImage, scheme: frame.style.colorScheme, pos: frame.style.backgroundPosition }

    renderer.close()
    return { initial, togglesOnUnrelated, withOverlay, afterRemove }
  })

  assert.equal(out.togglesOnUnrelated, 0, `expected 0 toggles on unrelated child addition, got ${JSON.stringify(out)}`)
  assert.ok(out.initial.bg.includes('255, 255, 255'), `expected white gutter bg initially, got ${JSON.stringify(out.initial)}`)
  assert.equal(out.initial.scheme, 'light')
  assert.equal(out.initial.pos, 'right top')
  assert.ok(out.withOverlay.bg.includes('0, 0, 0'), `expected black gutter bg when .overlay is added, got ${JSON.stringify(out.withOverlay)}`)
  assert.equal(out.withOverlay.scheme, 'dark')
  assert.equal(out.withOverlay.pos, 'left top')
  assert.ok(out.afterRemove.bg.includes('255, 255, 255'), `expected white gutter bg after .overlay is removed, got ${JSON.stringify(out.afterRemove)}`)
  assert.equal(out.afterRemove.scheme, 'light')
  assert.equal(out.afterRemove.pos, 'right top')
})

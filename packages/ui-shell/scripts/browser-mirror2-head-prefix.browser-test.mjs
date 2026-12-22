// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: <head> children ops must keep renderer CSP <meta> and
// style[data-chariox-native-scrollbar] at the front of <head> so @layer chariox-native-scrollbar
// remains the first cascade layer and beats page @layer !important scrollbar rules, and
// replacing <head> via an <html> children op must restore both renderer head nodes even when
// the replacement <head> contains a page-owned <meta http-equiv>.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Mirror', write: false,
})

test('MP-08/MP-10 Row 1449: <head> children op preserves native-scrollbar layer priority and replaced <head> restores renderer nodes', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{--mirror-frame-width:800px;--mirror-frame-height:600px;width:800px;height:600px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async () => ({ accepted: true }))
    await r.ready()
    const base = {
      wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1',
      css_width: 800, css_height: 600, device_scale_factor: 1,
      scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
    }
    const pageLayerCss = '@layer page { #scroller { scrollbar-width: auto !important; overflow: scroll; width: 200px; height: 200px; } }'
    await r.apply({
      ...base, base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false,
      nodes: [
        { id: 'n1', kind: 'document', parent: null },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'style', parent: 'n3', css: pageLayerCss },
        { id: 'n5', kind: 'element', tag: 'body', parent: 'n2' },
        { id: 'n6', kind: 'element', tag: 'div', parent: 'n5', attrs: { id: 'scroller' } },
        { id: 'n7', kind: 'element', tag: 'div', parent: 'n6', attrs: { style: 'height:800px' } },
      ],
    })
    const doc = r.frame.contentDocument
    const win = r.frame.contentWindow
    const headTags = () => Array.from(doc.head.children).map(el => el.localName + (el.hasAttribute('data-chariox-native-scrollbar') ? '[chariox-sb]' : el.getAttribute('http-equiv') ? `[http-equiv=${el.getAttribute('http-equiv')}]` : ''))
    const initial = {
      headTags: headTags(),
      scrollbarWidth: win.getComputedStyle(doc.getElementById('scroller')).scrollbarWidth,
      clientWidth: doc.getElementById('scroller').clientWidth,
    }

    // Dynamic <head> children op appends a second stylesheet (common on SPAs / Tailwind v4).
    await r.apply({
      ...base, base_sequence: 1, sequence: 2, reset: false,
      ops: [{
        op: 'children', id: 'n3', children: ['n4', 'n8'],
        nodes: [{ id: 'n8', kind: 'element', tag: 'style', parent: 'n3', css: 'body { background: #fff; }' }],
      }],
    })
    const afterHeadUpdate = {
      headTags: headTags(),
      scrollbarWidth: win.getComputedStyle(doc.getElementById('scroller')).scrollbarWidth,
      clientWidth: doc.getElementById('scroller').clientWidth,
    }

    // Replacing <head> via <html> children op must still install renderer CSP <meta> and
    // style[data-chariox-native-scrollbar] at the front before the new head's @layer styles.
    await r.apply({
      ...base, base_sequence: 2, sequence: 3, reset: false,
      ops: [{
        op: 'children', id: 'n2', children: ['n9', 'n5'],
        nodes: [
          { id: 'n9', kind: 'element', tag: 'head', parent: 'n2' },
          { id: 'n11', kind: 'element', tag: 'style', parent: 'n9', css: pageLayerCss },
        ],
      }],
    })
    const afterHeadReplace = {
      headTags: headTags(),
      scrollbarWidth: win.getComputedStyle(doc.getElementById('scroller')).scrollbarWidth,
      clientWidth: doc.getElementById('scroller').clientWidth,
      cspCount: Array.from(doc.head.querySelectorAll('meta[http-equiv="Content-Security-Policy"]')).length,
      sbCount: doc.head.querySelectorAll('style[data-chariox-native-scrollbar]').length,
    }
    r.close()
    return { initial, afterHeadUpdate, afterHeadReplace }
  })

  assert.equal(out.initial.scrollbarWidth, 'none')
  assert.equal(out.initial.clientWidth, 200)
  assert.equal(out.afterHeadUpdate.headTags[0], 'meta[http-equiv=Content-Security-Policy]', `CSP meta must stay first (${JSON.stringify(out.afterHeadUpdate.headTags)})`)
  assert.equal(out.afterHeadUpdate.headTags[1], 'style[chariox-sb]', `native-scrollbar style must stay second before page @layer styles (${JSON.stringify(out.afterHeadUpdate.headTags)})`)
  assert.equal(out.afterHeadUpdate.scrollbarWidth, 'none', `page @layer !important must not override chariox-native-scrollbar after <head> children op (${JSON.stringify(out.afterHeadUpdate)})`)
  assert.equal(out.afterHeadUpdate.clientWidth, 200, `native scrollbar gutter must not appear after <head> children op (${JSON.stringify(out.afterHeadUpdate)})`)
  assert.equal(out.afterHeadReplace.cspCount, 1, `replaced <head> must have renderer CSP meta even when page has <meta http-equiv> (${JSON.stringify(out.afterHeadReplace)})`)
  assert.equal(out.afterHeadReplace.sbCount, 1, `replaced <head> must restore style[data-chariox-native-scrollbar] (${JSON.stringify(out.afterHeadReplace)})`)
  assert.equal(out.afterHeadReplace.headTags[0], 'meta[http-equiv=Content-Security-Policy]')
  assert.equal(out.afterHeadReplace.headTags[1], 'style[chariox-sb]')
  assert.equal(out.afterHeadReplace.scrollbarWidth, 'none')
  assert.equal(out.afterHeadReplace.clientWidth, 200)
})

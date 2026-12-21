// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: BrowserMirror2Renderer.pressesLink() / pressesMirrorLink() follows
// composed Shadow DOM ancestors (assignedSlot -> parentElement -> ShadowRoot.host) so slotted links
// inside Web Components notify linkPress(), and stops at document boundaries so clicks inside an
// iframe wrapped in an outer <a> do not falsely trigger top-level linkPress().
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

test('MP-08/MP-10 Row 1449: pressesLink() follows composed slotted Shadow DOM links and stops at iframe document boundary', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async () => ({ accepted: true }))
    await r.ready()
    await r.apply({
      wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1',
      css_width: 800, css_height: 600, device_scale_factor: 1,
      scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
      base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false,
      nodes: [
        { id: 'n1', kind: 'document', parent: null },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'body', parent: 'n2' },
        // 1. Slotted light-DOM span inside Shadow DOM <a href="#"><slot></slot></a>
        { id: 'n5', kind: 'element', tag: 'my-card', parent: 'n4' },
        { id: 'n6', kind: 'shadow', parent: 'n5' },
        { id: 'n7', kind: 'element', tag: 'a', parent: 'n6', attrs: { href: '#' } },
        { id: 'n8', kind: 'element', tag: 'slot', parent: 'n7' },
        { id: 'n9', kind: 'element', tag: 'span', parent: 'n5' },
        { id: 'n24', kind: 'text', parent: 'n5', text: 'Direct slotted text' },
        // 2. Slotted light-DOM span inside Shadow DOM <div><slot></slot></div> (NOT a link)
        { id: 'n10', kind: 'element', tag: 'my-box', parent: 'n4' },
        { id: 'n11', kind: 'shadow', parent: 'n10' },
        { id: 'n12', kind: 'element', tag: 'div', parent: 'n11' },
        { id: 'n13', kind: 'element', tag: 'slot', parent: 'n12' },
        { id: 'n14', kind: 'element', tag: 'span', parent: 'n10' },
        // 3. Nested <iframe> wrapped inside outer <a href="#">: clicking inner <button> must NOT match outer <a>.
        { id: 'n15', kind: 'element', tag: 'a', parent: 'n4', attrs: { href: '#' } },
        { id: 'n16', kind: 'frame', tag: 'iframe', parent: 'n15' },
        { id: 'n17', kind: 'document', parent: 'n16' },
        { id: 'n18', kind: 'element', tag: 'html', parent: 'n17' },
        { id: 'n19', kind: 'element', tag: 'head', parent: 'n18' },
        { id: 'n20', kind: 'element', tag: 'body', parent: 'n18' },
        { id: 'n21', kind: 'element', tag: 'button', parent: 'n20' },
        // 4. Plain light-DOM link and link inside shadow root
        { id: 'n22', kind: 'element', tag: 'a', parent: 'n4', attrs: { href: '#' } },
        { id: 'n23', kind: 'element', tag: 'span', parent: 'n22' },
      ],
    })
    const results = {
      slottedLink: r.pressesLink('n9'),
      slottedTextLink: r.pressesLink('n24'),
      slottedNonLink: r.pressesLink('n14'),
      iframeInsideOuterLink: r.pressesLink('n21'),
      lightLink: r.pressesLink('n23'),
      shadowLinkDirect: r.pressesLink('n7'),
    }
    r.close()
    return results
  })

  assert.deepEqual(out, {
    slottedLink: true,
    slottedTextLink: true,
    slottedNonLink: false,
    iframeInsideOuterLink: false,
    lightLink: true,
    shadowLinkDirect: true,
  })
})

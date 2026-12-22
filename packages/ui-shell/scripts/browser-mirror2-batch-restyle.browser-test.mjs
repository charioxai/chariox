// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: verify multi-resource packets restyle each affected stylesheet at most once per packet
// (and never redundantly re-restyle or re-bind images already built during a reset packet).
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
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

const svgResource = (key, fill) => {
  const bytes = Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="${fill}"/></svg>`)
  return { key, resource_id: createHash('sha256').update(bytes).digest('hex'), mime_type: 'image/svg+xml', data_base64: bytes.toString('base64') }
}

test('Row 1449: multi-resource packets restyle each stylesheet once per packet and skip redundant reset re-hydration', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())

  const page = await browser.newPage({ viewport: { width: 600, height: 400 }, deviceScaleFactor: 2 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{width:600px;height:400px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const resetResources = Array.from({ length: 10 }, (_, i) => svgResource(`r${i + 1}`, `#00${String(i).repeat(4)}`))
  const deltaResources = Array.from({ length: 15 }, (_, i) => svgResource(`r${i + 11}`, `#${String(i % 10).repeat(2)}aa44`))

  const out = await page.evaluate(async ({ resetResources, deltaResources }) => {
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async () => ({ accepted: true }))
    await r.ready()
    const origRestyle = r.restyle.bind(r)
    const origImage = r.image.bind(r)
    let restyleCalls = 0, imageCalls = 0
    r.restyle = (...args) => { restyleCalls++; return origRestyle(...args) }
    r.image = (...args) => { imageCalls++; return origImage(...args) }

    const base = {
      wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1',
      css_width: 600, css_height: 400, device_scale_factor: 2,
      scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
    }
    const styleCss = [
      ...resetResources.map((res, i) => `.a${i}{background-image:url("mr:${res.key}")}`),
      ...deltaResources.map((res, i) => `.b${i}{background-image:url("mr:${res.key}")}`),
    ].join('\n')
    const adoptedCss = deltaResources.map((res, i) => `.c${i}{background-image:url("mr:${res.key}")}`).join('\n')
    const inlineCss = deltaResources.slice(0, 5).map(res => `url("mr:${res.key}")`).join(',')

    await r.apply({
      ...base, base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false,
      resources: resetResources,
      nodes: [
        { id: 'n1', kind: 'document', parent: null, adopted: [adoptedCss] },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'style', parent: 'n3', css: styleCss },
        { id: 'n5', kind: 'element', tag: 'body', parent: 'n2' },
        { id: 'n6', kind: 'element', tag: 'div', parent: 'n5', attrs: { id: 'inlineEl', style: `background-image:${inlineCss}` } },
        { id: 'n7', kind: 'element', tag: 'div', parent: 'n5', attrs: { id: 'deltaStyleEl', class: 'b14' } },
        { id: 'n8', kind: 'element', tag: 'div', parent: 'n5', attrs: { id: 'deltaAdoptedEl', class: 'c14' } },
        ...resetResources.map((res, i) => ({ id: `n${10 + i}`, kind: 'element', tag: 'img', parent: 'n5', res: res.key })),
        ...deltaResources.slice(0, 5).map((res, i) => ({ id: `n${20 + i}`, kind: 'element', tag: 'img', parent: 'n5', res: res.key, attrs: { id: `dimg${i}` } })),
      ],
    })
    const resetCounts = { restyleCalls, imageCalls }
    restyleCalls = 0
    imageCalls = 0

    // Delta packet delivers 15 CSS/image resources at once.
    await r.apply({ ...base, base_sequence: 1, sequence: 2, reset: false, resources: deltaResources, ops: [] })
    const deltaCounts = { restyleCalls, imageCalls }

    const d = r.frame.contentDocument
    const hydrated = {
      deltaStyle: d.defaultView.getComputedStyle(d.getElementById('deltaStyleEl')).backgroundImage.includes('data:image/svg+xml'),
      deltaAdopted: d.defaultView.getComputedStyle(d.getElementById('deltaAdoptedEl')).backgroundImage.includes('data:image/svg+xml'),
      inlineLast: d.getElementById('inlineEl').getAttribute('style')?.includes('data:image/svg+xml') && !d.getElementById('inlineEl').getAttribute('style')?.includes('mr:r'),
      deltaImgs: Array.from({ length: 5 }, (_, i) => d.getElementById(`dimg${i}`)?.getAttribute('src')?.startsWith('data:image/svg+xml')).every(Boolean),
    }

    r.close()
    return { resetCounts, deltaCounts, hydrated }
  }, { resetResources, deltaResources })

  await page.close()
  // Reset built 3 styled entries (adopted, <style>, inline style) and 15 images — zero redundant re-hydration passes.
  assert.deepEqual(out.resetCounts, { restyleCalls: 3, imageCalls: 15 })
  // Delta delivered 15 resources affecting all 3 styled entries and 5 images — each restyled exactly once.
  assert.deepEqual(out.deltaCounts, { restyleCalls: 3, imageCalls: 5 })
  assert.deepEqual(out.hydrated, { deltaStyle: true, deltaAdopted: true, inlineLast: true, deltaImgs: true })
})

// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: verify BrowserMirror2Renderer binds mirrored resource URLs (pending, hydrated, updated,
// and cleared) onto <input type="image"> elements without touching other input types.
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

const svgResource = (key, w, h, fill) => {
  const bytes = Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}"><rect width="${w}" height="${h}" fill="${fill}"/></svg>`)
  return { key, resource_id: createHash('sha256').update(bytes).digest('hex'), mime_type: 'image/svg+xml', data_base64: bytes.toString('base64') }
}

test('Row 1449: <input type="image"> binds pending, hydrated, replaced, and cleared Mirror2 resources', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())

  const page = await browser.newPage({ viewport: { width: 400, height: 300 }, deviceScaleFactor: 2 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{width:400px;height:300px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const r1 = svgResource('r1', 64, 32, '#00aa44')
  const r2 = svgResource('r2', 80, 40, '#2244dd')

  const out = await page.evaluate(async ({ r1, r2 }) => {
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async () => ({ accepted: true }))
    await r.ready()
    const base = {
      wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1',
      css_width: 400, css_height: 300, device_scale_factor: 2,
      scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
    }
    // Packet 1: <input type="image" res="r1"> before r1 bytes arrive -> gets PENDING_IMAGE; <input type="text"> stays without src.
    await r.apply({
      ...base, base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false,
      nodes: [
        { id: 'n1', kind: 'document', parent: null },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'body', parent: 'n2' },
        { id: 'n5', kind: 'element', tag: 'input', parent: 'n4', res: 'r1', attrs: { id: 'btn', type: 'image', alt: 'Go' } },
        { id: 'n6', kind: 'element', tag: 'input', parent: 'n4', res: 'r1', attrs: { id: 'txt', type: 'text' } },
      ],
    })
    const d = r.frame.contentDocument
    const btn = d.getElementById('btn')
    const txt = d.getElementById('txt')
    const pending = { btnHasSrc: btn.hasAttribute('src'), btnSrcPrefix: (btn.getAttribute('src') ?? '').slice(0, 14), txtHasSrc: txt.hasAttribute('src') }

    // Packet 2: r1 bytes arrive -> <input type="image"> hydrates and renders at 64x32.
    await r.apply({ ...base, base_sequence: 1, sequence: 2, reset: false, resources: [r1], ops: [] })
    await new Promise(res => setTimeout(res, 60))
    const b1 = btn.getBoundingClientRect()
    const hydrated = { btnSrc: btn.getAttribute('src')?.startsWith('data:image/svg+xml'), w: Math.round(b1.width), h: Math.round(b1.height), txtHasSrc: txt.hasAttribute('src') }

    // Packet 3: op 'res' swaps to r2 (80x40).
    await r.apply({ ...base, base_sequence: 2, sequence: 3, reset: false, resources: [r2], ops: [{ op: 'res', id: 'n5', res: 'r2' }] })
    await new Promise(res => setTimeout(res, 60))
    const b2 = btn.getBoundingClientRect()
    const swapped = { w: Math.round(b2.width), h: Math.round(b2.height) }

    // Packet 4: op 'res' clears to null -> src attribute removed.
    await r.apply({ ...base, base_sequence: 3, sequence: 4, reset: false, ops: [{ op: 'res', id: 'n5', res: null }] })
    const cleared = { btnHasSrc: btn.hasAttribute('src') }

    r.close()
    return { pending, hydrated, swapped, cleared }
  }, { r1, r2 })

  await page.close()
  assert.deepEqual(out.pending, { btnHasSrc: true, btnSrcPrefix: 'data:image/svg', txtHasSrc: false })
  assert.deepEqual(out.hydrated, { btnSrc: true, w: 64, h: 32, txtHasSrc: false })
  assert.deepEqual(out.swapped, { w: 80, h: 40 })
  assert.deepEqual(out.cleared, { btnHasSrc: false })
})

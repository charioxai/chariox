// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: verify DPR-scaled mirrored <img> keeps a non-empty src attribute so CSS :not([src]) / [src=""]
// rules (e.g. Conde Nast / wired.com) do not hide loaded photos, while preserving exact intrinsic density
// across DPR 1 and DPR 2 for both raster (PNG/WebP blob) and SVG (data:) resources.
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

test('Row 1449: DPR-scaled <img> retains non-empty src against :not([src]) while preserving intrinsic density at DPR 1 and DPR 2', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())

  // Generate a real 200x100 PNG via Chrome canvas so raster blob: URLs are tested alongside SVG data: URLs.
  const gen = await browser.newPage({ viewport: { width: 200, height: 100 } })
  const pngB64 = await gen.evaluate(() => {
    const c = document.createElement('canvas'); c.width = 200; c.height = 100
    const g = c.getContext('2d'); g.fillStyle = '#09f'; g.fillRect(0, 0, 200, 100)
    return c.toDataURL('image/png').split(',')[1]
  })
  await gen.close()
  const pngBytes = Buffer.from(pngB64, 'base64')
  const rPng = { key: 'r1', resource_id: createHash('sha256').update(pngBytes).digest('hex'), mime_type: 'image/png', data_base64: pngB64 }
  const rSvg = svgResource('r2', 400, 240, '#aa2255')

  for (const dpr of [1, 2]) {
    const page = await browser.newPage({ viewport: { width: 600, height: 600 }, deviceScaleFactor: dpr })
    await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
      ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{width:600px;height:600px}</style><div id="pane"></div>' })
      : route.abort())
    await page.goto('https://viewer.invalid/')
    await page.addScriptTag({ content: bundle.outputFiles[0].text })

    const out = await page.evaluate(async ({ rPng, rSvg, dpr }) => {
      const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async () => ({ accepted: true }))
      await r.ready()
      const base = {
        wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1',
        css_width: 600, css_height: 600, device_scale_factor: dpr,
        scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
      }
      await r.apply({
        ...base, base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false,
        resources: [rPng, rSvg],
        nodes: [
          { id: 'n1', kind: 'document', parent: null },
          { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
          { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
          { id: 'n4', kind: 'element', tag: 'style', parent: 'n3', css: '*{margin:0;border:0}img{display:block}img:not([src]),img[src=""]{visibility:hidden}' },
          { id: 'n5', kind: 'element', tag: 'body', parent: 'n2' },
          { id: 'n6', kind: 'element', tag: 'picture', parent: 'n5' },
          { id: 'n7', kind: 'element', tag: 'source', parent: 'n6', attrs: { media: '(min-width: 1px)' } },
          { id: 'n8', kind: 'element', tag: 'img', parent: 'n6', res: 'r1', attrs: { id: 'wired_pic', 'chariox-density': '1.324' } },
          { id: 'n9', kind: 'element', tag: 'img', parent: 'n5', res: 'r1', attrs: { id: 'half', 'chariox-density': '0.5' } },
          { id: 'n10', kind: 'element', tag: 'img', parent: 'n5', res: 'r1', attrs: { id: 'twox', 'chariox-density': '2' } },
          { id: 'n11', kind: 'element', tag: 'img', parent: 'n5', res: 'r2', attrs: { id: 'svg2x', 'chariox-density': '2' } },
          { id: 'n12', kind: 'element', tag: 'img', parent: 'n5', res: 'r1', attrs: { id: 'onex' } },
        ],
      })
      const d = r.frame.contentDocument
      await Promise.all([...d.querySelectorAll('img')].map(el => el.decode().catch(() => {})))
      const snap = () => Object.fromEntries([...d.querySelectorAll('img')].map(el => {
        const b = el.getBoundingClientRect()
        return [el.id, {
          w: Number(b.width.toFixed(2)),
          h: Number(b.height.toFixed(2)),
          vis: d.defaultView.getComputedStyle(el).visibility,
          hasSrc: el.hasAttribute('src'),
          srcNonEmpty: Boolean(el.getAttribute('src')),
          hasSizes: el.hasAttribute('sizes'),
        }]
      }))
      const loaded = snap()
      // Density drops back to 1 -> sizes and srcset cleaned up, src preserved.
      await r.apply({ ...base, base_sequence: 1, sequence: 2, reset: false, ops: [{ op: 'attr', id: 'n10', name: 'chariox-density', value: null }] })
      await new Promise(res => setTimeout(res, 50))
      await d.getElementById('twox').decode().catch(() => {})
      const reset1x = snap()
      // Density changes 1 -> 2 and 2 -> 4 on the same resource URL.
      await r.apply({ ...base, base_sequence: 2, sequence: 3, reset: false, ops: [{ op: 'attr', id: 'n10', name: 'chariox-density', value: '2' }] })
      await new Promise(res => setTimeout(res, 50))
      const up2x = snap()
      await r.apply({ ...base, base_sequence: 3, sequence: 4, reset: false, ops: [{ op: 'attr', id: 'n10', name: 'chariox-density', value: '4' }] })
      await new Promise(res => setTimeout(res, 50))
      const up4x = snap()
      // Resource cleared -> src, srcset, sizes all cleared.
      await r.apply({ ...base, base_sequence: 4, sequence: 5, reset: false, ops: [{ op: 'res', id: 'n8', res: null }] })
      const cleared = snap()
      r.close()
      return { loaded, reset1x, up2x, up4x, cleared }
    }, { rPng, rSvg, dpr })

    await page.close()

    for (const [id, expW, expH] of [
      ['wired_pic', 151.06, 75.53],
      ['half', 400, 200],
      ['twox', 100, 50],
      ['svg2x', 200, 120],
      ['onex', 200, 100],
    ]) {
      const m = out.loaded[id]
      assert.equal(m.vis, 'visible', `DPR=${dpr} ${id} must stay visible under img:not([src]){visibility:hidden}`)
      assert.equal(m.srcNonEmpty, true, `DPR=${dpr} ${id} must keep a non-empty src attribute`)
      assert.ok(Math.abs(m.w - expW) <= 0.5 && Math.abs(m.h - expH) <= 0.5, `DPR=${dpr} ${id} box ${m.w}x${m.h} expected ${expW}x${expH}`)
    }
    assert.equal(out.reset1x.twox.w, 200, `DPR=${dpr} twox reset to 1x must return to 200px`)
    assert.equal(out.reset1x.twox.hasSizes, false, `DPR=${dpr} twox reset to 1x must remove sizes`)
    assert.equal(out.up2x.twox.w, 100, `DPR=${dpr} twox 1x -> 2x must update to 100px`)
    assert.equal(out.up4x.twox.w, 50, `DPR=${dpr} twox 2x -> 4x must update to 50px`)
    assert.equal(out.cleared.wired_pic.hasSrc, false, `DPR=${dpr} cleared image must remove src`)
    assert.equal(out.cleared.wired_pic.hasSizes, false, `DPR=${dpr} cleared image must remove sizes`)
  }
})

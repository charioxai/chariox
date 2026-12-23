// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-10. A lazy image with `sizes="auto"` takes the room it has in Chrome, before and after its picture arrives.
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

const css = '*{margin:0;border:0}#far{height:20000px}.box{width:600px}.flex{display:flex}.fit{max-width:100%;height:auto}.free{width:auto;height:auto;max-width:100%}.full{width:100%;height:auto}img:is([sizes="auto" i],[sizes^="auto," i]){contain-intrinsic-size:3000px 1500px}'
const images = [
  { id: 'fit', wrap: 'box', class: 'fit', width: '668', height: '375', sizes: 'auto, 600px' },
  { id: 'free', wrap: 'box', class: 'free', width: '1536', height: '917', sizes: 'auto, (max-width: 1536px) 100vw, 1536px' },
  { id: 'full', wrap: 'box', class: 'full', width: '400', height: '400', sizes: 'AUTO' },
  { id: 'flex', wrap: 'box flex', class: 'free', width: '668', height: '375', sizes: 'auto,600px' },
  { id: 'eager', wrap: 'box', class: 'free', width: '668', height: '375', sizes: 'auto, 600px', loading: 'eager' },
  { id: 'plain', wrap: 'box', class: 'free', width: '668', height: '375', sizes: '600px' },
]

test('a lazy image with sizes="auto" takes the room it has in Chrome', async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const bytes = Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="674"><rect width="1200" height="674" fill="#179378"/></svg>')
  const native = `<!doctype html><style>${css}</style><div id="far"></div>${images.map(i => `<div class="${i.wrap}"><img id="${i.id}" class="${i.class}" width="${i.width}" height="${i.height}" loading="${i.loading ?? 'lazy'}" sizes="${i.sizes}" srcset="/${i.id}-a 400w, /${i.id}-b 1200w" src="/${i.id}-a"></div>`).join('')}`
  const open = async body => {
    const page = await browser.newPage({ viewport: { width: 800, height: 900 } })
    await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/' ? route.fulfill({ contentType: 'text/html', body }) : route.fulfill({ contentType: 'image/svg+xml', body: bytes }))
    await page.goto('https://viewer.invalid/')
    return page
  }
  const boxes = doc => Object.fromEntries([...doc.querySelectorAll('img')].map(image => [image.id, [image.offsetWidth, image.offsetHeight]]))
  const chrome = await (await open(native)).evaluate(`(${boxes})(document)`)
  assert.deepEqual(chrome.free, [600, 358], 'Chrome keeps room for a picture it has not asked for')

  const picture = { key: 'r1', resource_id: createHash('sha256').update(bytes).digest('hex'), mime_type: 'image/svg+xml', data_base64: bytes.toString('base64') }
  const page = await open('<!doctype html><style>*{margin:0}#pane{width:800px;height:900px}</style><div id="pane"></div>')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  const viewer = await page.evaluate(async ({ css, images, picture, boxes }) => {
    const read = new Function(`return ${boxes}`)()
    const renderer = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async () => ({ accepted: true }))
    await renderer.ready()
    const base = { wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1', css_width: 800, css_height: 900, device_scale_factor: 1, scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [] }
    const auto = sizes => /^auto(?:,|$)/i.exec(sizes)?.[0]
    await renderer.apply({ ...base, base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false, nodes: [
      { id: 'n1', kind: 'document', parent: null }, { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' }, { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
      { id: 'n4', kind: 'element', tag: 'style', parent: 'n3', css }, { id: 'n5', kind: 'element', tag: 'body', parent: 'n2' }, { id: 'n6', kind: 'element', tag: 'div', parent: 'n5', attrs: { id: 'far' } },
      ...images.flatMap((image, i) => [
        { id: `n${10 + 2 * i}`, kind: 'element', tag: 'div', parent: 'n5', attrs: { class: image.wrap } },
        { id: `n${11 + 2 * i}`, kind: 'element', tag: 'img', parent: `n${10 + 2 * i}`, res: 'r1', attrs: { id: image.id, class: image.class, width: image.width, height: image.height, loading: image.loading ?? 'lazy', ...(auto(image.sizes) ? { 'chariox-sizes': auto(image.sizes) } : {}) } },
      ]),
    ] })
    const doc = renderer.frame.contentDocument, waiting = read(doc)
    await renderer.apply({ ...base, base_sequence: 1, sequence: 2, reset: false, resources: [picture], ops: images.map((_, i) => ({ op: 'attr', id: `n${11 + 2 * i}`, name: 'chariox-density', value: '2' })) })
    const arrived = read(doc), density = async () => { await doc.querySelector('#full').decode(); return 1200 / doc.querySelector('#full').naturalWidth }
    const densities = [await density()]
    for (const [i, value] of ['1', '3', null].entries()) {
      await renderer.apply({ ...base, base_sequence: 2 + i, sequence: 3 + i, reset: false, ops: [{ op: 'attr', id: 'n15', name: 'chariox-density', value }] })
      densities.push(await density())
    }
    // The page takes `auto` away again (a script that writes the measured width).
    await renderer.apply({ ...base, base_sequence: 5, sequence: 6, reset: false, ops: [{ op: 'attr', id: 'n13', name: 'chariox-sizes', value: null }] })
    const sizes = doc.querySelector('#free').getAttribute('sizes')
    renderer.close()
    return { waiting, arrived, densities, sizes }
  }, { css, images, picture, boxes: String(boxes) })
  assert.deepEqual(viewer.waiting, chrome, 'before the picture arrives')
  for (const { id, sizes } of images) if (/^auto/i.test(sizes)) assert.deepEqual(viewer.arrived[id], chrome[id], `${id} keeps its room when the picture arrives`)
  assert.deepEqual(viewer.densities, [2, 1, 3, 1], 'the picture keeps its density (object-fit: none), also when that changes')
  assert.doesNotMatch(viewer.sizes ?? '', /^auto/i, 'without `auto` the image follows its picture again')
})

// SPDX-License-Identifier: AGPL-3.0-only
// The view follows a height change above the reading position only where the viewer's own Chrome does: each case runs in the
// view and, as the measure, in an ordinary page of the same browser.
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

const css = `*{margin:0;box-sizing:border-box}#head{height:116px}#ad{height:200px}.p{height:100px}`
  + `.stuck #head{position:fixed;top:0;left:0;right:0}.flat #wrap{padding-top:0}#wrap{padding-top:116px}#main{margin-top:116px}.near #main{margin-top:0}`
  + `.lift #main{position:relative;top:-116px}.gone #ad{display:none}`
// name, element, attribute, value
const cases = [
  ['an ad above shrinks', 'ad', 'style', 'height:84px'],
  ['an ad above grows', 'ad', 'style', 'height:316px'],
  ['an ad above goes', 'body', 'class', 'gone'],
  ['the header leaves the flow, by its own style', 'head', 'style', 'position:fixed;top:0;left:0;right:0'],
  ['the header leaves the flow, by a class on the body', 'body', 'class', 'stuck'],
  ['a header inside a box leaves the flow', 'inner', 'style', 'position:absolute;top:0'],
  ['the padding of a box around the text goes', 'body', 'class', 'flat'],
  ['the margin of the text goes', 'main', 'style', 'margin-top:0'],
  ['the margin of the text goes, by a class on the body', 'body', 'class', 'near'],
  ['the text is lifted', 'body', 'class', 'lift'],
  ['the height of a box around the text is set', 'wrap', 'style', 'height:9000px;padding-top:0'],
]

for (const native of [true, false]) test(`the view follows a height change above the text where Chrome does, and nowhere else${native ? '' : ', in a browser without scroll anchoring'}`, async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const lines = Array.from({ length: 60 }, (_, i) => `<div class="p" id="p${i}">Line ${i}</div>`).join('')
  const html = `<!doctype html><html><head><style>${css}</style></head><body><div id="head">Header</div><div id="box"><div id="inner" style="height:60px">Inner</div></div><div id="wrap"><div id="ad">Ad</div><div id="main">${lines}</div></div></body></html>`
  const run = async (name, id, attribute, value) => {
    const page = await browser.newPage({ viewport: { width: 800, height: 800 }, deviceScaleFactor: 1 })
    await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
      ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{--mirror-frame-width:800px;--mirror-frame-height:800px;width:800px;height:800px}</style><div id="pane"></div>' })
      : route.request().url() === 'https://site.invalid/' ? route.fulfill({ contentType: 'text/html', body: html }) : route.abort())
    await page.goto('https://site.invalid/')
    const plain = await page.evaluate(async ({ id, attribute, value }) => {
      const frame = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
      scrollTo(0, 1320); await frame()
      ;(id === 'body' ? document.body : document.getElementById(id)).setAttribute(attribute, value); await frame()
      return Math.round(scrollY)
    }, { id, attribute, value })
    await page.goto('https://viewer.invalid/')
    if (!native) await page.evaluate(() => { CSS.supports = () => false })
    await page.addScriptTag({ content: bundle.outputFiles[0].text })
    const view = await page.evaluate(async ({ css, id, attribute, value }) => {
      const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async () => ({ accepted: true }))
      await r.ready()
      const ids = new Map(), n = name => { if (!ids.has(name)) ids.set(name, `n${ids.size + 1}`); return ids.get(name) }
      const el = (id, tag, parent, attrs) => ({ id: n(id), kind: 'element', tag, parent: n(parent), ...(attrs ? { attrs } : {}) })
      const text = (id, parent, text) => ({ id: n(id), kind: 'text', parent: n(parent), text })
      const nodes = [
        { id: n('doc'), kind: 'document', parent: null }, el('html', 'html', 'doc'), el('meta', 'head', 'html'),
        { id: n('css'), kind: 'element', tag: 'style', parent: n('meta'), css }, el('body', 'body', 'html'),
        el('head', 'div', 'body', { id: 'head' }), text('t1', 'head', 'Header'), el('box', 'div', 'body', { id: 'box' }), el('inner', 'div', 'box', { id: 'inner', style: 'height:60px' }),
        el('wrap', 'div', 'body', { id: 'wrap' }), el('ad', 'div', 'wrap', { id: 'ad' }), el('main', 'div', 'wrap', { id: 'main' }),
        ...Array.from({ length: 60 }, (_, i) => [el(`p${i}`, 'div', 'main', { id: `p${i}`, class: 'p' }), text(`x${i}`, `p${i}`, `Line ${i}`)]).flat(),
      ]
      const base = { wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd', css_width: 800, css_height: 800, device_scale_factor: 1, scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [] }
      const frame = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
      await r.apply({ ...base, base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false, nodes })
      for (let i = 0; i < 40 && !r.painted; i++) await new Promise(resolve => setTimeout(resolve, 10))
      await frame()
      const win = r.frame.contentWindow, moved = new Promise(resolve => win.addEventListener('scroll', resolve, { once: true }))
      win.scrollTo({ top: 1320, behavior: 'instant' }); await moved; await frame()
      await r.apply({ ...base, base_sequence: 1, sequence: 2, reset: false, ops: [{ op: 'attr', id: n(id), name: attribute, value }] })
      return Math.round(win.scrollY)
    }, { css, id, attribute, value })
    await page.close()
    return [name, plain, view]
  }
  const got = await Promise.all(cases.map(c => run(...c)))
  for (const [name, plain, view] of got) t.diagnostic(`${name}: Chrome ${plain}, view ${view}`)
  assert.deepEqual(got.map(([name, , view]) => [name, view]), got.map(([name, plain]) => [name, plain]))
  assert.ok(new Set(got.map(([, plain]) => plain)).size >= 3, 'the cases differ in Chrome')
})

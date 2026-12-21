// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: uaState() raises region patches in element.ownerDocument (including
// nested mirrored iframes), cleanly transitions <dialog popover> between :modal and :popover-open,
// and isolates popover/dialog/indeterminate/custom_invalid updates so one failure cannot abort the rest.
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

test('MP-08/MP-10 Row 1449: uaState raises nested-iframe patches, switches <dialog popover> modes, and isolates state failures', async t => {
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
    await r.apply({
      ...base, base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false,
      nodes: [
        { id: 'n1', kind: 'document', parent: null },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n13', kind: 'element', tag: 'style', parent: 'n3', css: 'dialog::backdrop{background:transparent}' },
        { id: 'n4', kind: 'element', tag: 'body', parent: 'n2' },
        { id: 'n5', kind: 'element', tag: 'dialog', parent: 'n4', attrs: { id: 'combo', popover: 'manual', style: 'position:fixed;left:500px;top:0;width:80px;height:80px;margin:0' }, state: { modal: true } },
        { id: 'n6', kind: 'element', tag: 'input', parent: 'n4', attrs: { id: 'chk', type: 'checkbox', popover: 'auto' } },
        { id: 'n7', kind: 'frame', tag: 'iframe', parent: 'n4', attrs: { id: 'childFrame', style: 'width:300px;height:300px;border:0' } },
        { id: 'n8', kind: 'document', parent: 'n7' },
        { id: 'n9', kind: 'element', tag: 'html', parent: 'n8' },
        { id: 'n10', kind: 'element', tag: 'head', parent: 'n9' },
        { id: 'n11', kind: 'element', tag: 'body', parent: 'n9' },
        { id: 'n12', kind: 'element', tag: 'dialog', parent: 'n11', attrs: { id: 'innerDlg', style: 'position:fixed;inset:0;width:200px;height:200px;margin:0;padding:0;border:0;background:red' } },
      ],
    })

    r.frame.style.visibility = 'visible'
    const doc = r.frame.contentDocument
    const combo = doc.getElementById('combo')
    const chk = doc.getElementById('chk')
    const iframe = doc.getElementById('childFrame')
    const iframeDoc = iframe.contentDocument

    // Mount a viewer region patch in the nested iframe's top layer (just like browser-mirror2-region-surface.ts).
    const patch = iframeDoc.createElement('div')
    patch.setAttribute('data-chariox-region-video', 'r1')
    patch.setAttribute('popover', 'manual')
    patch.style.cssText = 'position:fixed;left:0;top:0;width:200px;height:200px;margin:0;padding:0;border:0;background:rgb(0,200,0);pointer-events:auto'
    iframeDoc.documentElement.append(patch)
    patch.showPopover()

    // 1. Open modal <dialog> inside the nested iframe: raisePatches must target iframeDoc so green patch stays painted above red modal dialog.
    await r.apply({
      ...base, base_sequence: 1, sequence: 2, reset: false,
      ops: [{ op: 'state', id: 'n12', state: { modal: true } }],
    })
    const hostRect = r.frame.getBoundingClientRect()
    const frameRect = iframe.getBoundingClientRect()
    const samplePt = { x: Math.round(hostRect.left + frameRect.left + 100), y: Math.round(hostRect.top + frameRect.top + 100) }
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
    window.__testRenderer = r

    // 2. Switch <dialog popover> from :modal -> :popover-open, then back to :modal.
    const comboInitiallyModal = combo.matches(':modal')
    await r.apply({
      ...base, base_sequence: 2, sequence: 3, reset: false,
      ops: [{ op: 'state', id: 'n5', state: { modal: false, popover_open: true } }],
    })
    const comboAsPopover = { modal: combo.matches(':modal'), popoverOpen: combo.matches(':popover-open') }
    await r.apply({
      ...base, base_sequence: 3, sequence: 4, reset: false,
      ops: [{ op: 'state', id: 'n5', state: { modal: true, popover_open: false } }],
    })
    const comboBackToModal = { modal: combo.matches(':modal'), popoverOpen: combo.matches(':popover-open') }

    // 3. If showPopover() throws on an <input type="checkbox" popover>, indeterminate and custom_invalid must still apply!
    chk.showPopover = () => { throw new DOMException('blocked', 'InvalidStateError') }
    await r.apply({
      ...base, base_sequence: 4, sequence: 5, reset: false,
      ops: [{ op: 'state', id: 'n6', state: { popover_open: true, indeterminate: true, custom_invalid: true } }],
    })
    const chkState = { indeterminate: chk.indeterminate, customError: chk.validity.customError }

    return { samplePt, comboInitiallyModal, comboAsPopover, comboBackToModal, chkState }
  })

  const pngBase64 = (await page.screenshot()).toString('base64')
  const rgb = await page.evaluate(async ({ b64, pt }) => {
    window.__testRenderer?.close()
    const bytes = Uint8Array.from(atob(b64), c => c.charCodeAt(0))
    const bmp = await createImageBitmap(new Blob([bytes], { type: 'image/png' }))
    const c = document.createElement('canvas'); c.width = bmp.width; c.height = bmp.height
    const ctx = c.getContext('2d'); ctx.drawImage(bmp, 0, 0)
    const d = ctx.getImageData(pt.x, pt.y, 1, 1).data
    return [d[0], d[1], d[2]]
  }, { b64: pngBase64, pt: out.samplePt })

  assert.ok(rgb[1] > 100 && rgb[0] < 40, `nested iframe green region patch must paint above iframe modal dialog (got rgb=${JSON.stringify(rgb)})`)
  assert.equal(out.comboInitiallyModal, true)
  assert.deepEqual(out.comboAsPopover, { modal: false, popoverOpen: true }, `dialog popover must transition cleanly from :modal to :popover-open (${JSON.stringify(out.comboAsPopover)})`)
  assert.deepEqual(out.comboBackToModal, { modal: true, popoverOpen: false }, `dialog popover must transition cleanly from :popover-open to :modal (${JSON.stringify(out.comboBackToModal)})`)
  assert.deepEqual(out.chkState, { indeterminate: true, customError: true }, `showPopover failure must not abort indeterminate or setCustomValidity (${JSON.stringify(out.chkState)})`)
})

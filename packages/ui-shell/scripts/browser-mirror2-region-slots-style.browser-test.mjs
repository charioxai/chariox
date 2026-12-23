// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: Mirror2RegionSlots recomputes composited size and inline canvas
// layout on size ops, state ops, and non-style/class attribute changes on composed ancestors
// (including Shadow DOM wrappers and documentElement/body), while keeping unrelated sibling
// HUD ticks on the fast path.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-region-slots.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'SlotsMod', write: false,
})

test('MP-08/MP-10 Row 1449: Mirror2RegionSlots refreshes composited size on size ops and ancestor data/state changes', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>body{margin:0}[data-zoom="1"] #vid{transform:scale(1.5);transform-origin:top left}[data-inline="1"] #can{display:inline!important}</style><div id="root"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const root = document.getElementById('root')
    root.innerHTML = `
      <div id="stage">
        <video id="vid" style="display:block;width:200px;height:100px"></video>
      </div>
      <div id="slotHost">
        <video id="slotVid" style="display:block;width:120px;height:60px"></video>
      </div>
      <div id="canWrap">
        <canvas id="can" width="200" height="100" style="display:block;width:200px;height:100px"></canvas>
      </div>
      <div id="hud">0:00</div>
    `
    const sr = document.getElementById('slotHost').attachShadow({ mode: 'open' })
    sr.innerHTML = '<style>[data-fade="1"]{opacity:0.5}</style><div id="shadowWrap"><slot></slot></div>'

    const vid = document.getElementById('vid')
    const slotVid = document.getElementById('slotVid')
    const can = document.getElementById('can')
    const stage = document.getElementById('stage')
    const shadowWrap = sr.getElementById('shadowWrap')
    const canWrap = document.getElementById('canWrap')
    const hud = document.getElementById('hud')

    const records = new Map([
      ['n10', { id: 'n10', kind: 'tile', tag: 'video', size: [200, 100] }],
      ['n11', { id: 'n11', kind: 'tile', tag: 'video', size: [120, 60] }],
      ['n12', { id: 'n12', kind: 'tile', tag: 'canvas', size: [200, 100] }],
    ])
    const nodes = new Map([
      ['n1', stage],
      ['n2', shadowWrap],
      ['n3', canWrap],
      ['n4', hud],
      ['n10', vid],
      ['n11', slotVid],
      ['n12', can],
    ])
    const idsByNode = new Map([...nodes].map(([id, node]) => [node, id]))
    let latest = [], published
    const allVisible = new Promise(resolve => { published = resolve })
    const slots = new SlotsMod.Mirror2RegionSlots('sub-1', {
      owner: document,
      record: id => records.get(id),
      node: id => nodes.get(id),
      id: node => idsByNode.get(node),
      bind: () => () => {},
    }, slots => { latest = slots; if (slots.length === 3) published() })

    slots.add('n10')
    slots.add('n11')
    slots.add('n12')

    const pkt = (sequence, ops = [], reset = false) => ({
      wire: 2, document_id: 'doc-1', sequence, reset,
      css_width: 800, css_height: 600, device_scale_factor: 1,
      scroll: [0, 0], focused: null, resources: [], tiles: [], ops,
    })

    // Initial snapshot packet.
    slots.apply(pkt(1, [], true))
    await allVisible

    const slotOf = id => latest.find(s => s.region_id === id)
    const initVid = slotOf('n10')
    const initSlotVid = slotOf('n11')
    const initCan = slotOf('n12')

    // 1. Canvas resizes via a `size` op (no style/class op): composited slot size MUST update from [200, 100] to [320, 160].
    can.style.width = '320px'
    can.style.height = '160px'
    records.get('n12').size = [320, 160]
    const p2 = pkt(2, [{ op: 'size', id: 'n12', size: [320, 160] }])
    slots.restoreLayout(p2)
    slots.apply(p2)
    const afterResizeCan = slotOf('n12')

    // 2. Ancestor data-zoom="1" scales #vid via CSS selector without class/style op: slot MUST become composited [300, 150].
    stage.setAttribute('data-zoom', '1')
    const p3 = pkt(3, [{ op: 'attr', id: 'n1', name: 'data-zoom', value: '1' }])
    slots.restoreLayout(p3)
    slots.apply(p3)
    const afterZoomVid = slotOf('n10')

    // 3. Shadow DOM wrapper around <slot> sets data-fade="1" (opacity: 0.5): slotted #slotVid MUST become composited [120, 60].
    shadowWrap.setAttribute('data-fade', '1')
    const p4 = pkt(4, [{ op: 'attr', id: 'n2', name: 'data-fade', value: '1' }])
    slots.restoreLayout(p4)
    slots.apply(p4)
    const afterShadowFade = slotOf('n11')

    // 4. Ancestor data-inline="1" switches #can to display:inline; restoreLayout + apply MUST re-apply inline-block normalization,
    // and removing data-inline MUST restore #can's original display:block (not leave inline-block stuck!).
    canWrap.setAttribute('data-inline', '1')
    const p5 = pkt(5, [{ op: 'attr', id: 'n3', name: 'data-inline', value: '1' }])
    slots.restoreLayout(p5)
    slots.apply(p5)
    const canDisplayAfterInlineAttr = can.style.getPropertyValue('display')

    canWrap.removeAttribute('data-inline')
    const p5b = pkt(6, [{ op: 'attr', id: 'n3', name: 'data-inline', value: null }])
    slots.restoreLayout(p5b)
    slots.apply(p5b)
    const canDisplayRestoredBlock = can.style.getPropertyValue('display')

    // 5. Unrelated sibling HUD attribute mutation must NOT invalidate or recreate unchanged slots (slot object identity preserved).
    const beforeHudCan = slotOf('n12')
    const beforeHudVid = slotOf('n10')
    hud.setAttribute('data-tick', '42')
    const p6 = pkt(7, [{ op: 'attr', id: 'n4', name: 'data-tick', value: '42' }])
    slots.restoreLayout(p6)
    slots.apply(p6)
    const hudPreservedSlots = slotOf('n12') === beforeHudCan && slotOf('n10') === beforeHudVid && slotOf('n10').sequence === 7

    slots.close()
    return {
      initVidComposited: initVid?.composited ?? null,
      initSlotVidComposited: initSlotVid?.composited ?? null,
      initCanSize: initCan?.size ?? null,
      afterResizeCanSize: afterResizeCan?.size ?? null,
      afterResizeCanComposited: afterResizeCan?.composited ?? null,
      afterZoomVidComposited: afterZoomVid?.composited ?? null,
      afterZoomVidSize: afterZoomVid?.size ?? null,
      afterShadowFadeComposited: afterShadowFade?.composited ?? null,
      canDisplayAfterInlineAttr,
      canDisplayRestoredBlock,
      hudPreservedSlots,
    }
  })

  assert.equal(out.initVidComposited, null, 'initial unscaled video is non-composited')
  assert.equal(out.initSlotVidComposited, null, 'initial opaque slotted video is non-composited')
  assert.deepEqual(out.initCanSize, [200, 100])
  assert.deepEqual(out.afterResizeCanSize, [320, 160], `canvas size op must refresh composited slot size (got ${JSON.stringify(out.afterResizeCanSize)})`)
  assert.deepEqual(out.afterResizeCanComposited, [320, 160])
  assert.deepEqual(out.afterZoomVidComposited, [300, 150], `ancestor data-zoom attr must promote video to composited [300, 150] (got ${JSON.stringify(out.afterZoomVidComposited)})`)
  assert.deepEqual(out.afterZoomVidSize, [300, 150])
  assert.deepEqual(out.afterShadowFadeComposited, [120, 60], `Shadow DOM slot-wrapper data-fade attr must promote slotted video to composited (got ${JSON.stringify(out.afterShadowFadeComposited)})`)
  assert.equal(out.canDisplayAfterInlineAttr, 'inline-block', `ancestor data-inline attr must trigger canvas inline-block normalization (got ${out.canDisplayAfterInlineAttr})`)
  assert.equal(out.canDisplayRestoredBlock, 'block', `removing ancestor data-inline attr must restore original canvas display:block (got ${out.canDisplayRestoredBlock})`)
  assert.equal(out.hudPreservedSlots, true, 'unrelated sibling HUD attr mutation must keep existing slot objects')
})

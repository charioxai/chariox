// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2925: real-Chrome verification of browser text selection on/across links and after/during scroll glides.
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

const CHROME = process.env.CHROMIUM_EXECUTABLE || '/opt/google/chrome/chrome'

test('Row 2925: link selection, 1-3px clicks, draggable/img links, phone touch scroll on link, and mid-glide selection', { timeout: 30_000 }, async t => {
  const browser = await chromium.launch({
    executablePath: CHROME,
    headless: true,
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())

  // --- Desktop Chrome checks ---
  const page = await browser.newPage({ viewport: { width: 900, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{--mirror-frame-width:900px;--mirror-frame-height:600px;width:900px;height:600px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const rects = await page.evaluate(async () => {
    window.__sent = []
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async action => {
      window.__sent.push(action)
      return { accepted: true }
    })
    window.__r = r
    await r.ready()
    const tallNodes = []
    for (let i = 0; i < 40; i++) {
      const pId = `n${100 + i * 2}`, tId = `n${101 + i * 2}`
      tallNodes.push(
        { id: pId, kind: 'element', tag: 'p', parent: 'n4', attrs: { id: `row-${i}`, style: 'height:50px;margin:0;font:18px/50px sans-serif;' } },
        { id: tId, kind: 'text', parent: pId, text: `Article paragraph number ${i} with selectable words` },
      )
    }
    await r.apply({
      wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
      sequence: 1, base_sequence: null, reset: true, css_width: 900, css_height: 600,
      device_scale_factor: 1, snapshot_complete: true, scroll: [0, 0], focused: null,
      root: 'n1',
      nodes: [
        { id: 'n1', kind: 'document', parent: null },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'body', parent: 'n2', attrs: { style: 'margin:0;padding:16px;font:18px/28px sans-serif;' } },
        { id: 'n5', kind: 'element', tag: 'h2', parent: 'n4', attrs: { style: 'margin:0 0 12px 0;' } },
        { id: 'n6', kind: 'element', tag: 'a', parent: 'n5', attrs: { id: 'headline', href: '#' } },
        { id: 'n7', kind: 'text', parent: 'n6', text: 'iiiiiii Headline inside one link' },
        { id: 'n8', kind: 'element', tag: 'p', parent: 'n4', attrs: { id: 'para', style: 'margin:0 0 12px 0;' } },
        { id: 'n9', kind: 'text', parent: 'n8', text: 'Before ' },
        { id: 'n10', kind: 'element', tag: 'a', parent: 'n8', attrs: { id: 'midlink', href: '#' } },
        { id: 'n11', kind: 'text', parent: 'n10', text: 'linked words' },
        { id: 'n12', kind: 'text', parent: 'n8', text: ' after' },
        { id: 'n13', kind: 'element', tag: 'a', parent: 'n4', attrs: { id: 'sortable', href: '#', draggable: 'true', style: 'display:inline-block;margin:0 16px 12px 0;' } },
        { id: 'n14', kind: 'text', parent: 'n13', text: 'Sortable link' },
        { id: 'n15', kind: 'element', tag: 'a', parent: 'n4', attrs: { id: 'imglink', href: '#', style: 'display:inline-block;' } },
        { id: 'n16', kind: 'element', tag: 'img', parent: 'n15', attrs: { id: 'pic', width: '80', height: '40', style: 'display:block;width:80px;height:40px;background:#888;' } },
        ...tallNodes,
      ],
      ops: [], resources: [], tiles: [],
    })
    const doc = r.frame.contentDocument
    const box = sel => {
      const b = doc.querySelector(sel).getBoundingClientRect()
      return { x: b.left, y: b.top, w: b.width, h: b.height }
    }
    return { headline: box('#headline'), para: box('#para'), sortable: box('#sortable'), pic: box('#pic') }
  })
  await page.waitForFunction(() => window.__r.acceptsInput, undefined, { timeout: 5000 })
  const frameBox = await (await page.waitForSelector('#pane iframe')).boundingBox()
  const at = (x, y) => [frameBox.x + x, frameBox.y + y]
  const cdp = await page.context().newCDPSession(page)
  let pointer = [0, 0], held = false
  const sendMouse = (type, extra = {}) => cdp.send('Input.dispatchMouseEvent', {
    type, x: pointer[0], y: pointer[1],
    button: held || type !== 'mouseMoved' ? 'left' : 'none',
    buttons: held ? 1 : 0, ...extra,
  })
  const mouse = {
    move: async (x, y, { steps = 1 } = {}) => {
      const [x0, y0] = pointer
      for (let i = 1; i <= steps; i++) {
        pointer = [x0 + (x - x0) * i / steps, y0 + (y - y0) * i / steps]
        await sendMouse('mouseMoved')
      }
    },
    down: () => { held = true; return sendMouse('mousePressed', { clickCount: 1 }) },
    up: () => { held = false; return sendMouse('mouseReleased', { clickCount: 1 }) },
  }
  const wait = ms => new Promise(resolve => setTimeout(resolve, ms))
  const drain = () => page.evaluate(() => window.__sent.splice(0))
  const clearSel = () => page.evaluate(() => window.__r.frame.contentDocument.getSelection().removeAllRanges())

  // 1) Dragging inside ONE link selects text and MUST NOT open (click) the link.
  await drain()
  await mouse.move(...at(rects.headline.x + 50, rects.headline.y + rects.headline.h / 2))
  await mouse.down()
  await mouse.move(...at(rects.headline.x + 170, rects.headline.y + rects.headline.h / 2), { steps: 6 })
  await mouse.up()
  await wait(40)
  const linkDragSel = await page.evaluate(() => window.__r.frame.contentDocument.getSelection().toString())
  const linkDragActions = await drain()
  assert.ok(linkDragSel.trim().length >= 3, `dragging inside a link must select text, got "${linkDragSel}"`)
  assert.ok(linkDragActions.some(a => a.kind === 'selection'), `must enqueue selection input, got ${JSON.stringify(linkDragActions)}`)
  assert.equal(linkDragActions.some(a => a.kind === 'click'), false, `selecting inside a link must NOT click/open the link, got ${JSON.stringify(linkDragActions)}`)

  // 2) Plain click AND 1-3px jittery click on a link MUST still click/open the link.
  await clearSel()
  await drain()
  await mouse.move(...at(rects.headline.x + 10, rects.headline.y + rects.headline.h / 2))
  await mouse.down()
  await mouse.up()
  await wait(40)
  const plainClickActions = await drain()
  assert.ok(plainClickActions.some(a => a.kind === 'click'), `plain click on link must open it, got ${JSON.stringify(plainClickActions)}`)

  for (const dx of [1, 2, 3]) {
    await clearSel()
    await drain()
    const sx = rects.headline.x + 6 + dx
    const sy = rects.headline.y + rects.headline.h / 2
    await mouse.move(...at(sx, sy))
    await mouse.down()
    await mouse.move(...at(sx + dx, sy), { steps: 2 })
    await mouse.up()
    await wait(40)
    const jitterActions = await drain()
    assert.ok(jitterActions.some(a => a.kind === 'click'), `${dx}px jitter click on link must still open it, got ${JSON.stringify(jitterActions)}`)
    assert.equal(jitterActions.some(a => a.kind === 'selection'), false, `${dx}px jitter click on link must not emit selection, got ${JSON.stringify(jitterActions)}`)
  }

  // 3) Drag starting beside a link and going across it selects all spanned text without clicking.
  await clearSel()
  await drain()
  await mouse.move(...at(rects.para.x + 2, rects.para.y + rects.para.h / 2))
  await mouse.down()
  await mouse.move(...at(rects.para.x + 230, rects.para.y + rects.para.h / 2), { steps: 8 })
  await mouse.up()
  await wait(40)
  const acrossSel = await page.evaluate(() => window.__r.frame.contentDocument.getSelection().toString())
  const acrossActions = await drain()
  assert.ok(acrossSel.includes('linked words'), `drag across link must include link text, got "${acrossSel}"`)
  assert.ok(acrossActions.some(a => a.kind === 'selection'), 'drag across link must emit selection')
  assert.equal(acrossActions.some(a => a.kind === 'click'), false, 'drag across link must not click link')

  // 4) Explicit draggable="true" link and <img> inside link still forward native drag.
  await clearSel()
  await drain()
  await mouse.move(...at(rects.sortable.x + 10, rects.sortable.y + rects.sortable.h / 2))
  await mouse.down()
  await mouse.move(...at(rects.sortable.x + 90, rects.sortable.y + rects.sortable.h / 2), { steps: 4 })
  await mouse.up()
  await wait(40)
  const sortableActions = await drain()
  assert.ok(sortableActions.some(a => a.kind === 'drag'), `draggable=true link must still forward drag, got ${JSON.stringify(sortableActions)}`)

  await clearSel()
  await drain()
  await mouse.move(...at(rects.pic.x + 15, rects.pic.y + 15))
  await mouse.down()
  await mouse.move(...at(rects.pic.x + 65, rects.pic.y + 15), { steps: 4 })
  await mouse.up()
  await wait(40)
  const imgActions = await drain()
  assert.ok(imgActions.some(a => a.kind === 'drag'), `img inside link must still forward drag, got ${JSON.stringify(imgActions)}`)

  // 5) Scrolling first, then selecting DURING an active wheel glide:
  //    - no jump to unelapsed glide target
  //    - scroll_to at the arrested position goes ahead of selection
  //    - selected text matches the words actually visible under the pointer
  await clearSel()
  await drain()
  const midGlide = await page.evaluate(async () => {
    const doc = window.__r.frame.contentDocument
    const view = doc.defaultView
    doc.body.dispatchEvent(new view.WheelEvent('wheel', { deltaY: 900, deltaMode: 0, clientX: 200, clientY: 200, bubbles: true, cancelable: true }))
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
    const scrollBeforePress = view.scrollY
    const targetRow = Array.from(doc.querySelectorAll('p[id^="row-"]')).find(el => {
      const b = el.getBoundingClientRect()
      return b.top >= 80 && b.bottom <= 520
    })
    const b = targetRow.getBoundingClientRect()
    return {
      scrollBeforePress,
      rowId: targetRow.id,
      rowText: targetRow.textContent,
      x: b.left + 10,
      y: b.top + b.height / 2,
    }
  })
  assert.ok(midGlide.scrollBeforePress > 0 && midGlide.scrollBeforePress < 850, `expected mid-glide scrollY, got ${midGlide.scrollBeforePress}`)
  await mouse.move(...at(midGlide.x, midGlide.y))
  await mouse.down()
  const scrollAfterPress = await page.evaluate(() => window.__r.frame.contentDocument.defaultView.scrollY)
  await mouse.move(...at(midGlide.x + 190, midGlide.y), { steps: 6 })
  await mouse.up()
  await wait(80)
  const scrollAfterUp = await page.evaluate(() => window.__r.frame.contentDocument.defaultView.scrollY)
  const glideSel = await page.evaluate(() => window.__r.frame.contentDocument.getSelection().toString())
  const glideActions = await drain()
  assert.ok(Math.abs(scrollAfterUp - scrollAfterPress) <= 2, `page must not jump during mid-glide selection (press=${scrollAfterPress}, up=${scrollAfterUp})`)
  assert.ok(glideSel.trim().length >= 4 && midGlide.rowText.includes(glideSel.trim()), `selected text "${glideSel}" must match visible row "${midGlide.rowText}"`)
  const selIdx = glideActions.findIndex(a => a.kind === 'selection')
  const scrollIdx = glideActions.findLastIndex((a, i) => a.kind === 'scroll_to' && i < selIdx)
  assert.ok(selIdx >= 0, `must emit selection after mid-glide drag, got ${JSON.stringify(glideActions)}`)
  assert.ok(scrollIdx >= 0 && scrollIdx < selIdx, `scroll_to must precede selection in queue (scrollIdx=${scrollIdx}, selIdx=${selIdx}, actions=${JSON.stringify(glideActions)})`)
  assert.ok(Math.abs(glideActions[scrollIdx].y - scrollAfterUp) <= 2, `scroll_to y (${glideActions[scrollIdx].y}) must match arrested scrollY (${scrollAfterUp})`)
  await page.close()

  // --- Phone touch checks: tap, long press, and touch scroll starting on a link remain unchanged ---
  const phoneCtx = await browser.newContext({ viewport: { width: 390, height: 700 }, hasTouch: true, isMobile: true, deviceScaleFactor: 1 })
  const phonePage = await phoneCtx.newPage()
  await phonePage.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{--mirror-frame-width:390px;--mirror-frame-height:700px;width:390px;height:700px}</style><div id="pane"></div>' })
    : route.abort())
  await phonePage.goto('https://viewer.invalid/')
  await phonePage.addScriptTag({ content: bundle.outputFiles[0].text })
  const phoneBox = await phonePage.evaluate(async () => {
    window.__sent = []
    window.__ctx = []
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async action => {
      window.__sent.push(action)
      if (action.kind === 'click' && action.button === 'right') {
        return { accepted: true, context_menu: { handled: false, link_url: 'https://example.invalid/article', editable: false, selection_text: '' } }
      }
      return { accepted: true }
    })
    r.onContextMenu = req => window.__ctx.push(req)
    window.__r = r
    await r.ready()
    const filler = Array.from({ length: 30 }, (_, i) => [
      { id: `n${50 + i * 2}`, kind: 'element', tag: 'p', parent: 'n4', attrs: { style: 'height:60px;margin:0;' } },
      { id: `n${51 + i * 2}`, kind: 'text', parent: `n${50 + i * 2}`, text: `Line ${i}` },
    ]).flat()
    await r.apply({
      wire: 2, subscription_id: 's2', tab_id: 't2', generation: 1, document_id: 'd2',
      sequence: 1, base_sequence: null, reset: true, css_width: 390, css_height: 700,
      device_scale_factor: 1, snapshot_complete: true, scroll: [0, 0], focused: null,
      root: 'n1',
      nodes: [
        { id: 'n1', kind: 'document', parent: null },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'body', parent: 'n2', attrs: { style: 'margin:0;padding:16px;font:18px/32px sans-serif;' } },
        { id: 'n10', kind: 'element', tag: 'div', parent: 'n4', attrs: { style: 'height:320px;' } },
        { id: 'n5', kind: 'element', tag: 'a', parent: 'n4', attrs: { id: 'phonelink', href: '#', style: 'display:block;padding:16px 0;' } },
        { id: 'n6', kind: 'text', parent: 'n5', text: 'Phone headline link' },
        ...filler,
      ],
      ops: [], resources: [], tiles: [],
    })
    const b = r.frame.contentDocument.querySelector('#phonelink').getBoundingClientRect()
    return { x: Math.round(b.left + 40), y: Math.round(b.top + b.height / 2) }
  })
  await phonePage.waitForFunction(() => window.__r.acceptsInput, undefined, { timeout: 5000 })
  const phoneCdp = await phoneCtx.newCDPSession(phonePage)
  // 1) Touch tap on link still clicks it
  await phoneCdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: phoneBox.x, y: phoneBox.y, id: 1 }] })
  await phoneCdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
  await wait(80)
  const tapActions = await phonePage.evaluate(() => window.__sent.splice(0))
  assert.ok(tapActions.some(a => a.kind === 'click' && a.node_id === 'n5'), `touch tap on link must still click, got ${JSON.stringify(tapActions)}`)
  assert.equal(tapActions.some(a => a.kind === 'selection'), false, `touch tap on link must not select text, got ${JSON.stringify(tapActions)}`)
  // 2) Long press on link does not activate desktop link-drag selection or misfire click, and its touch contextmenu still opens for the link
  await phoneCdp.send('Input.synthesizeTapGesture', { x: phoneBox.x, y: phoneBox.y, duration: 700, tapCount: 1, gestureSourceType: 'touch' })
  await wait(80)
  const longPressActions = await phonePage.evaluate(() => window.__sent.splice(0))
  assert.equal(longPressActions.some(a => a.kind === 'click'), false, `long press on link must not fire primary click, got ${JSON.stringify(longPressActions)}`)
  assert.equal(longPressActions.some(a => a.kind === 'selection'), false, `long press on link must not hijack into desktop link-drag selection, got ${JSON.stringify(longPressActions)}`)
  await phonePage.evaluate(({ x, y }) => {
    const link = window.__r.frame.contentDocument.querySelector('#phonelink')
    link.dispatchEvent(new PointerEvent('contextmenu', { bubbles: true, cancelable: true, clientX: x, clientY: y, pointerType: 'touch', button: -1 }))
  }, phoneBox)
  await wait(80)
  const longPressCtx = await phonePage.evaluate(() => ({ ctx: window.__ctx.splice(0), sent: window.__sent.splice(0) }))
  assert.equal(longPressCtx.ctx.length, 1, `long-press touch contextmenu on link must open browser menu, got ${JSON.stringify(longPressCtx)}`)
  assert.equal(longPressCtx.ctx[0].linkUrl, 'https://example.invalid/article')
  // 3) Touch scroll starting on link scrolls smoothly without clicking
  await phoneCdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: phoneBox.x, y: phoneBox.y, id: 2 }] })
  for (let i = 1; i <= 10; i++) {
    await phoneCdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: phoneBox.x, y: phoneBox.y - i * 24, id: 2 }] })
    await wait(16)
  }
  await phoneCdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
  await wait(120)
  const phoneScrollY = await phonePage.evaluate(() => window.__r.frame.contentDocument.defaultView.scrollY)
  const phoneScrollActions = await phonePage.evaluate(() => window.__sent.splice(0))
  assert.ok(phoneScrollY > 100, `touch scroll starting on a link must scroll page, got scrollY=${phoneScrollY}`)
  assert.ok(phoneScrollActions.some(a => a.kind === 'scroll_to' && a.y > 100), `touch scroll must forward scroll_to, got ${JSON.stringify(phoneScrollActions)}`)
  assert.equal(phoneScrollActions.some(a => a.kind === 'click'), false, `touch scroll starting on a link must not click it, got ${JSON.stringify(phoneScrollActions)}`)
  await phoneCtx.close()
})

test('Row 2925: covering/stretched links select underlying text, preserve clicks and touch scroll, and dispose safely on cross-origin defaultView', { timeout: 30_000 }, async t => {
  const browser = await chromium.launch({
    executablePath: CHROME,
    headless: true,
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())

  const page = await browser.newPage({ viewport: { width: 900, height: 760 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{--mirror-frame-width:900px;--mirror-frame-height:760px;width:900px;height:760px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const rects = await page.evaluate(async () => {
    window.__sent = []
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async action => {
      window.__sent.push(action)
      return { accepted: true }
    })
    window.__r = r
    await r.ready()
    await r.apply({
      wire: 2, subscription_id: 's3', tab_id: 't3', generation: 1, document_id: 'd3',
      sequence: 1, base_sequence: null, reset: true, css_width: 900, css_height: 760,
      device_scale_factor: 1, snapshot_complete: true, scroll: [0, 0], focused: null,
      root: 'n1',
      nodes: [
        { id: 'n1', kind: 'document', parent: null },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        {
          id: 'n5', kind: 'element', tag: 'style', parent: 'n3',
          css: [
            '.card{position:relative;width:300px;padding:10px;margin:0 0 12px 0;background:#fff;border:1px solid #ddd;}',
            '.cover{position:absolute;inset:0;z-index:2;}',
            '.stretched::after{content:"";position:absolute;inset:0;z-index:2;}',
            '.sr-only{position:absolute;width:1px;height:1px;overflow:hidden;clip:rect(0,0,0,0);white-space:nowrap;}',
          ].join(''),
        },
        { id: 'n4', kind: 'element', tag: 'body', parent: 'n2', attrs: { style: 'margin:0;padding:16px;font:18px/26px sans-serif;background:#f7f7f7;' } },

        // Card A: separate see-through overlay <a class="cover"> covering multi-line h2 + p
        { id: 'n10', kind: 'element', tag: 'article', parent: 'n4', attrs: { id: 'card-overlay', class: 'card' } },
        { id: 'n11', kind: 'element', tag: 'h2', parent: 'n10', attrs: { id: 'cov-h2', style: 'margin:0 0 8px 0;font:700 20px/26px sans-serif;' } },
        { id: 'n12', kind: 'text', parent: 'n11', text: 'First line headline wraps onto second line here' },
        { id: 'n13', kind: 'element', tag: 'p', parent: 'n10', attrs: { id: 'cov-p', style: 'margin:0;font:16px/22px sans-serif;' } },
        { id: 'n14', kind: 'text', parent: 'n13', text: 'Covered summary paragraph under overlay link.' },
        { id: 'n15', kind: 'element', tag: 'a', parent: 'n10', attrs: { id: 'cov-a', href: '#', class: 'cover' } },
        { id: 'n16', kind: 'element', tag: 'span', parent: 'n15', attrs: { class: 'sr-only' } },
        { id: 'n17', kind: 'text', parent: 'n16', text: 'Hidden screen reader label' },

        // Card B: stretched a::after overlay on headline covering sibling summary paragraph
        { id: 'n20', kind: 'element', tag: 'article', parent: 'n4', attrs: { id: 'card-pseudo', class: 'card' } },
        { id: 'n21', kind: 'element', tag: 'h2', parent: 'n20', attrs: { style: 'margin:0 0 8px 0;font:700 20px/26px sans-serif;' } },
        { id: 'n22', kind: 'element', tag: 'a', parent: 'n21', attrs: { id: 'pseudo-a', href: '#', class: 'stretched' } },
        { id: 'n23', kind: 'text', parent: 'n22', text: 'Pseudo stretched headline text' },
        { id: 'n24', kind: 'element', tag: 'p', parent: 'n20', attrs: { id: 'pseudo-p', style: 'margin:0;font:16px/22px sans-serif;' } },
        { id: 'n25', kind: 'text', parent: 'n24', text: 'Sibling summary covered by pseudo element.' },

        // Card C: plain lead text beside/above a covering-link card + pointer-events:none text under cover
        { id: 'n30', kind: 'element', tag: 'p', parent: 'n4', attrs: { id: 'outside-lead', style: 'margin:0 0 6px 0;width:300px;' } },
        { id: 'n31', kind: 'text', parent: 'n30', text: 'Outside plain intro' },
        { id: 'n32', kind: 'element', tag: 'article', parent: 'n4', attrs: { id: 'card-pe', class: 'card' } },
        { id: 'n33', kind: 'element', tag: 'p', parent: 'n32', attrs: { id: 'pe-none-p', style: 'margin:0;pointer-events:none;font:16px/22px sans-serif;' } },
        { id: 'n34', kind: 'text', parent: 'n33', text: 'Pointer events none text under cover' },
        { id: 'n35', kind: 'element', tag: 'a', parent: 'n32', attrs: { id: 'pe-a', href: '#', class: 'cover' } },

        // Card D: icon-prefixed link + masked/unselectable elements under a covering link
        { id: 'n40', kind: 'element', tag: 'p', parent: 'n4', attrs: { style: 'margin:0 0 12px 0;' } },
        { id: 'n41', kind: 'element', tag: 'a', parent: 'n40', attrs: { id: 'icon-a', href: '#', style: 'display:inline-flex;align-items:center;gap:6px;' } },
        { id: 'n42', kind: 'element', tag: 'span', parent: 'n41', attrs: { style: 'display:inline-block;width:14px;height:14px;background:#333;' } },
        { id: 'n43', kind: 'text', parent: 'n41', text: 'Icon prefixed link headline' },

        { id: 'n50', kind: 'element', tag: 'article', parent: 'n4', attrs: { id: 'card-guards', class: 'card' } },
        { id: 'n51', kind: 'mask', tag: 'div', parent: 'n50', size: [200, 22] },
        { id: 'n52', kind: 'element', tag: 'p', parent: 'n50', attrs: { id: 'noselect-under', style: 'margin:0;user-select:none;font:16px/22px sans-serif;' } },
        { id: 'n53', kind: 'text', parent: 'n52', text: 'Unselectable caption under cover' },
        { id: 'n54', kind: 'element', tag: 'a', parent: 'n50', attrs: { id: 'guards-a', href: '#', class: 'cover' } },
      ],
      ops: [], resources: [], tiles: [],
    })
    const doc = r.frame.contentDocument
    const box = sel => {
      const b = doc.querySelector(sel).getBoundingClientRect()
      return { x: b.left, y: b.top, w: b.width, h: b.height }
    }
    const lineRects = sel => {
      const el = doc.querySelector(sel)
      const range = doc.createRange()
      range.selectNodeContents(el.firstChild)
      return Array.from(range.getClientRects()).map(r => ({ x: r.left, y: r.top, w: r.width, h: r.height }))
    }
    return {
      covH2Lines: lineRects('#cov-h2'),
      covP: box('#cov-p'),
      pseudoA: box('#pseudo-a'),
      pseudoP: box('#pseudo-p'),
      outsideLead: box('#outside-lead'),
      peNoneP: box('#pe-none-p'),
      iconA: box('#icon-a'),
      noselectUnder: box('#noselect-under'),
    }
  })
  assert.ok(rects.covH2Lines.length >= 2, `expected multi-line covered headline, got ${JSON.stringify(rects.covH2Lines)}`)
  await page.waitForFunction(() => window.__r.acceptsInput, undefined, { timeout: 5000 })
  const frameBox = await (await page.waitForSelector('#pane iframe')).boundingBox()
  const at = (x, y) => [frameBox.x + x, frameBox.y + y]
  const cdp = await page.context().newCDPSession(page)
  let pointer = [0, 0], held = false
  const sendMouse = (type, extra = {}) => cdp.send('Input.dispatchMouseEvent', {
    type, x: pointer[0], y: pointer[1],
    button: held || type !== 'mouseMoved' ? 'left' : 'none',
    buttons: held ? 1 : 0, ...extra,
  })
  const mouse = {
    move: async (x, y, { steps = 1 } = {}) => {
      const [x0, y0] = pointer
      for (let i = 1; i <= steps; i++) {
        pointer = [x0 + (x - x0) * i / steps, y0 + (y - y0) * i / steps]
        await sendMouse('mouseMoved')
      }
    },
    down: () => { held = true; return sendMouse('mousePressed', { clickCount: 1 }) },
    up: () => { held = false; return sendMouse('mouseReleased', { clickCount: 1 }) },
  }
  const wait = ms => new Promise(resolve => setTimeout(resolve, ms))
  const drain = () => page.evaluate(() => window.__sent.splice(0))
  const clearSel = () => page.evaluate(() => window.__r.frame.contentDocument.getSelection().removeAllRanges())
  const getSel = () => page.evaluate(() => window.__r.frame.contentDocument.getSelection().toString())

  // A1) Dragging across line 2 of a multi-line headline under an overlay <a> selects line-2 text without clicking.
  await clearSel(); await drain()
  const line2 = rects.covH2Lines[1]
  await mouse.move(...at(line2.x + 8, line2.y + line2.h / 2))
  await mouse.down()
  await mouse.move(...at(line2.x + Math.min(line2.w - 6, 150), line2.y + line2.h / 2), { steps: 6 })
  await mouse.up()
  await wait(40)
  const covLine2Sel = await getSel()
  const covLine2Actions = await drain()
  assert.ok(covLine2Sel.trim().length >= 4 && !covLine2Sel.includes('First') && !covLine2Sel.includes('Hidden'),
    `drag on line 2 of covered headline must select line-2 text (not line 1 or sr-only), got "${covLine2Sel}"`)
  assert.ok(covLine2Actions.some(a => a.kind === 'selection'), `must emit selection, got ${JSON.stringify(covLine2Actions)}`)
  assert.equal(covLine2Actions.some(a => a.kind === 'click'), false, `drag on covered headline must not click, got ${JSON.stringify(covLine2Actions)}`)

  // A2) Dragging across covered summary <p> selects summary words without clicking.
  await clearSel(); await drain()
  await mouse.move(...at(rects.covP.x + 8, rects.covP.y + 10))
  await mouse.down()
  await mouse.move(...at(rects.covP.x + 190, rects.covP.y + 10), { steps: 6 })
  await mouse.up()
  await wait(40)
  const covPSel = await getSel()
  const covPActions = await drain()
  assert.ok(covPSel.includes('summary') || covPSel.includes('Covered'),
    `drag on covered summary must select summary text, got "${covPSel}"`)
  assert.ok(covPActions.some(a => a.kind === 'selection'), `must emit selection, got ${JSON.stringify(covPActions)}`)
  assert.equal(covPActions.some(a => a.kind === 'click'), false, `drag on covered summary must not click, got ${JSON.stringify(covPActions)}`)

  // A3) Plain click and 2px jitter click on covered headline/summary MUST still click/open the covering link.
  for (const dx of [0, 2]) {
    await clearSel(); await drain()
    const sx = rects.covP.x + 40, sy = rects.covP.y + 10
    await mouse.move(...at(sx, sy))
    await mouse.down()
    if (dx > 0) await mouse.move(...at(sx + dx, sy), { steps: 2 })
    await mouse.up()
    await wait(40)
    const clickActions = await drain()
    assert.ok(clickActions.some(a => a.kind === 'click' && a.node_id === 'n15'),
      `${dx}px click on covered card must still open link n15, got ${JSON.stringify(clickActions)}`)
    assert.equal(clickActions.some(a => a.kind === 'selection'), false,
      `${dx}px click on covered card must not emit selection, got ${JSON.stringify(clickActions)}`)
  }

  // B0) Stretched a::after headline itself selects headline text without clicking.
  await clearSel(); await drain()
  await mouse.move(...at(rects.pseudoA.x + 8, rects.pseudoA.y + rects.pseudoA.h / 2))
  await mouse.down()
  await mouse.move(...at(rects.pseudoA.x + 170, rects.pseudoA.y + rects.pseudoA.h / 2), { steps: 6 })
  await mouse.up()
  await wait(40)
  const pseudoASel = await getSel()
  const pseudoAActions = await drain()
  assert.ok(pseudoASel.includes('Pseudo') || pseudoASel.includes('stretched'),
    `drag on headline with a::after must select headline text, got "${pseudoASel}"`)
  assert.ok(pseudoAActions.some(a => a.kind === 'selection'))
  assert.equal(pseudoAActions.some(a => a.kind === 'click'), false)

  // B1) Stretched a::after covering sibling <p> summary selects summary text (not collapsing to A@0 or headline end).
  await clearSel(); await drain()
  await mouse.move(...at(rects.pseudoP.x + 8, rects.pseudoP.y + 10))
  await mouse.down()
  await mouse.move(...at(rects.pseudoP.x + 190, rects.pseudoP.y + 10), { steps: 6 })
  await mouse.up()
  await wait(40)
  const pseudoPSel = await getSel()
  const pseudoPActions = await drain()
  assert.ok(pseudoPSel.includes('summary') || pseudoPSel.includes('Sibling'),
    `drag on summary covered by a::after must select summary text, got "${pseudoPSel}"`)
  assert.ok(pseudoPActions.some(a => a.kind === 'selection'), `must emit selection, got ${JSON.stringify(pseudoPActions)}`)
  assert.equal(pseudoPActions.some(a => a.kind === 'click'), false, `drag on a::after summary must not click, got ${JSON.stringify(pseudoPActions)}`)

  // B2) Plain click & 2px jitter click on sibling <p> covered by a::after STILL opens #pseudo-a.
  for (const dx of [0, 2]) {
    await clearSel(); await drain()
    const sx = rects.pseudoP.x + 35, sy = rects.pseudoP.y + 10
    await mouse.move(...at(sx, sy))
    await mouse.down()
    if (dx > 0) await mouse.move(...at(sx + dx, sy), { steps: 2 })
    await mouse.up()
    await wait(40)
    const clickActions = await drain()
    assert.ok(clickActions.some(a => a.kind === 'click' && a.node_id === 'n22'),
      `${dx}px click on a::after card must still open n22, got ${JSON.stringify(clickActions)}`)
    assert.equal(clickActions.some(a => a.kind === 'selection'), false)
  }

  // C) Drag starting OUTSIDE a covering-link card and crossing into pointer-events:none text under the cover.
  await clearSel(); await drain()
  await mouse.move(...at(rects.outsideLead.x + 10, rects.outsideLead.y + rects.outsideLead.h / 2))
  await mouse.down()
  await mouse.move(...at(rects.peNoneP.x + 160, rects.peNoneP.y + 10), { steps: 8 })
  await mouse.up()
  await wait(40)
  const crossCoverSel = await getSel()
  const crossCoverActions = await drain()
  assert.ok(crossCoverSel.includes('Pointer') || crossCoverSel.includes('events'),
    `drag from outside into covering-link card with pointer-events:none text must select covered text, got "${crossCoverSel}"`)
  assert.ok(crossCoverActions.some(a => a.kind === 'selection'))
  assert.equal(crossCoverActions.some(a => a.kind === 'click'), false)

  // D) Icon-prefixed link drag starting over the icon selects link text instead of collapsing to A@0.
  await clearSel(); await drain()
  await mouse.move(...at(rects.iconA.x + 4, rects.iconA.y + rects.iconA.h / 2))
  await mouse.down()
  await mouse.move(...at(rects.iconA.x + 150, rects.iconA.y + rects.iconA.h / 2), { steps: 6 })
  await mouse.up()
  await wait(40)
  const iconSel = await getSel()
  const iconActions = await drain()
  assert.ok(iconSel.includes('Icon') || iconSel.includes('prefixed'),
    `drag starting on icon inside link must select link text, got "${iconSel}"`)
  assert.ok(iconActions.some(a => a.kind === 'selection'))
  assert.equal(iconActions.some(a => a.kind === 'click'), false)

  // E) user-select:none underneath a covering link must NOT be selected.
  await clearSel(); await drain()
  await mouse.move(...at(rects.noselectUnder.x + 8, rects.noselectUnder.y + 10))
  await mouse.down()
  await mouse.move(...at(rects.noselectUnder.x + 160, rects.noselectUnder.y + 10), { steps: 5 })
  await mouse.up()
  await wait(40)
  const noSel = await getSel()
  assert.equal(noSel.trim(), '', `user-select:none text under covering link must not be selected, got "${noSel}"`)

  // F) P2: close() must not throw SecurityError when owner.defaultView access throws during iframe teardown.
  const closeError = await page.evaluate(() => {
    const owner = document
    const desc = Object.getOwnPropertyDescriptor(Document.prototype, 'defaultView')
    Object.defineProperty(owner, 'defaultView', {
      configurable: true,
      get() {
        return {
          get removeEventListener() {
            throw new DOMException('Blocked a frame from accessing a cross-origin frame.', 'SecurityError')
          },
        }
      },
    })
    try {
      window.__r.close()
      return null
    } catch (err) {
      return String(err)
    } finally {
      if (desc) Object.defineProperty(owner, 'defaultView', desc)
      else delete owner.defaultView
    }
  })
  assert.equal(closeError, null, `close() must ignore cross-origin defaultView SecurityError, got: ${closeError}`)
  await page.close()

  // G) Phone touch tap + scroll on a covering-link card remain untouched.
  const phoneCtx = await browser.newContext({ viewport: { width: 390, height: 700 }, hasTouch: true, isMobile: true, deviceScaleFactor: 1 })
  const phonePage = await phoneCtx.newPage()
  await phonePage.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{--mirror-frame-width:390px;--mirror-frame-height:700px;width:390px;height:700px}</style><div id="pane"></div>' })
    : route.abort())
  await phonePage.goto('https://viewer.invalid/')
  await phonePage.addScriptTag({ content: bundle.outputFiles[0].text })
  const phoneCardBox = await phonePage.evaluate(async () => {
    window.__sent = []
    const r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async action => {
      window.__sent.push(action)
      return { accepted: true }
    })
    window.__r = r
    await r.ready()
    const filler = Array.from({ length: 28 }, (_, i) => [
      { id: `n${100 + i * 2}`, kind: 'element', tag: 'p', parent: 'n4', attrs: { style: 'height:60px;margin:0;' } },
      { id: `n${101 + i * 2}`, kind: 'text', parent: `n${100 + i * 2}`, text: `Filler line ${i}` },
    ]).flat()
    await r.apply({
      wire: 2, subscription_id: 's4', tab_id: 't4', generation: 1, document_id: 'd4',
      sequence: 1, base_sequence: null, reset: true, css_width: 390, css_height: 700,
      device_scale_factor: 1, snapshot_complete: true, scroll: [0, 0], focused: null,
      root: 'n1',
      nodes: [
        { id: 'n1', kind: 'document', parent: null },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'body', parent: 'n2', attrs: { style: 'margin:0;padding:16px;font:18px/28px sans-serif;' } },
        { id: 'n10', kind: 'element', tag: 'div', parent: 'n4', attrs: { style: 'height:240px;' } },
        { id: 'n11', kind: 'element', tag: 'article', parent: 'n4', attrs: { style: 'position:relative;padding:12px;' } },
        { id: 'n12', kind: 'element', tag: 'p', parent: 'n11', attrs: { id: 'phone-cov-p', style: 'margin:0;' } },
        { id: 'n13', kind: 'text', parent: 'n12', text: 'Mobile summary covered by stretched link' },
        { id: 'n14', kind: 'element', tag: 'a', parent: 'n11', attrs: { id: 'phone-cov-a', href: '#', style: 'position:absolute;inset:0;' } },
        ...filler,
      ],
      ops: [], resources: [], tiles: [],
    })
    const b = r.frame.contentDocument.querySelector('#phone-cov-p').getBoundingClientRect()
    return { x: Math.round(b.left + 40), y: Math.round(b.top + b.height / 2) }
  })
  await phonePage.waitForFunction(() => window.__r.acceptsInput, undefined, { timeout: 5000 })
  const phoneCdp = await phoneCtx.newCDPSession(phonePage)
  await phoneCdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: phoneCardBox.x, y: phoneCardBox.y, id: 1 }] })
  await phoneCdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
  await wait(80)
  const tapActs = await phonePage.evaluate(() => window.__sent.splice(0))
  assert.ok(tapActs.some(a => a.kind === 'click' && a.node_id === 'n14'), `phone tap on covered card must click n14, got ${JSON.stringify(tapActs)}`)
  assert.equal(tapActs.some(a => a.kind === 'selection'), false)
  await phoneCdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: phoneCardBox.x, y: phoneCardBox.y, id: 2 }] })
  for (let i = 1; i <= 10; i++) {
    await phoneCdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: phoneCardBox.x, y: phoneCardBox.y - i * 24, id: 2 }] })
    await wait(16)
  }
  await phoneCdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
  await wait(120)
  const sy = await phonePage.evaluate(() => window.__r.frame.contentDocument.defaultView.scrollY)
  const scrollActs = await phonePage.evaluate(() => window.__sent.splice(0))
  assert.ok(sy > 100, `touch scroll starting on covered card must scroll, got scrollY=${sy}`)
  assert.equal(scrollActs.some(a => a.kind === 'click'), false)
  assert.equal(scrollActs.some(a => a.kind === 'selection'), false)
  await phoneCtx.close()
})

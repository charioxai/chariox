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

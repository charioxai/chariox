// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A page changes above or beside what the person reads. The view of the kernel's page ends where plain Chrome does: the same
// changes run in both, in one real Chromium, and the two scroll positions are compared.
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

const css = '*{margin:0}body{font:16px/1.37 sans-serif}#side,#main{position:relative}#side{float:left;width:200px}#main{margin-left:220px}p{padding:3px 0}.ad{height:0}#head{position:sticky;top:0;height:50px;background:#eee}'
const rows = (tag, n, height) => Array.from({ length: n }, (_, i) => [`${tag}${i}`, `height:${height}px`])
// `own`: a rule only Chrome's own scroll anchoring keeps, not the stand-in for browsers without it.
// Each: the page's blocks as [id, parent, style], where it is scrolled to, and the changes as [id, style].
const main = rows('m', 40, 90.4), side = rows('s', 60, 60)
const page = [['side', 'body', ''], ...side.map(([id, style]) => [id, 'side', style]), ['main', 'body', ''], ['ad', 'main', 'height:0'], ...main.map(([id, style]) => [id, 'main', style])]
const single = [['main', 'body', 'margin-left:0'], ['ad', 'main', 'height:0'], ['ad2', 'main', 'height:0'], ...main.map(([id, style]) => [id, 'main', style])]
const CASES = {
  'a column beside the first one grows': { page, at: 1000, changes: [['ad', 'height:250px']] },
  'the first column grows above the view': { page, at: 1000, changes: [['s2', 'height:200px']] },
  'an ad opens above by a part of a pixel': { page: single, at: 1000, changes: [['ad', 'height:43.81px']] },
  'two ads open one after the other': { page: single, at: 1000, own: true, changes: [['ad', 'height:33.3px'], ['ad2', 'height:70.45px']] },
  'a menu above leaves the flow of the page': { page: single.map(block => block[0] === 'ad' ? ['ad', 'main', 'height:44px'] : block), at: 1000, own: true, changes: [['ad', 'height:44px;position:fixed'], ['ad2', 'height:30px']] },
  'an ad above opens and closes': { page: single, at: 1000, changes: [['ad', 'height:250px'], ['ad', 'height:0']] },
  'the space for a header is left out': { page: single, at: 1000, root: 'html{scroll-padding-top:120px}', changes: [['m10', 'height:160px']] },
  'the block cut by the top edge grows': { page: single, at: 1000, changes: [['m11', 'height:160px']] },
  'what is in view grows below its start': { page: single, at: 1000, changes: [['m14', 'height:300px']] },
}

for (const native of [true, false]) test(`the page keeps its place as in Chrome${native ? '' : ', in a browser without scroll anchoring'}`, async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  for (const [name, { page: blocks, at, changes, root = '' }] of Object.entries(CASES).filter(([, { own }]) => native || !own)) await t.test(name, async t => {
    const context = await browser.newContext({ viewport: { width: 800, height: 600 } })
    t.after(() => context.close())
    const plain = await context.newPage()
    await plain.setContent(`<!doctype html><style>${css}${root}</style><body></body>`)
    const expected = await plain.evaluate(async ({ blocks, at, changes }) => {
      const frame = () => new Promise(resolve => requestAnimationFrame(() => setTimeout(resolve, 0)))
      for (const [id, parent, style] of blocks) { const el = document.createElement('div'); el.id = id; el.style.cssText = style; (parent === 'body' ? document.body : document.getElementById(parent)).append(el) }
      scrollTo(0, at); await frame(); await frame()
      const seen = []
      for (const [id, style] of changes) { document.getElementById(id).style.cssText = style; await frame(); await frame(); seen.push(scrollY) }
      return seen
    }, { blocks, at, changes })
    const viewer = await context.newPage()
    await viewer.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
      ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{--mirror-frame-width:800px;--mirror-frame-height:600px;width:800px;height:600px}</style><div id="pane"></div>' })
      : route.abort())
    await viewer.goto('https://viewer.invalid/')
    if (!native) await viewer.evaluate(() => { CSS.supports = () => false })
    await viewer.addScriptTag({ content: bundle.outputFiles[0].text })
    const ours = await viewer.evaluate(async ({ blocks, at, changes, css }) => {
      const wait = ms => new Promise(resolve => setTimeout(resolve, ms))
      const view = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async () => ({ accepted: true }))
      await view.ready()
      const ids = new Map([['body', 'n5']]); blocks.forEach(([id], i) => ids.set(id, `n${10 + i}`))
      const base = { wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd', css_width: 800, css_height: 600, device_scale_factor: 1, scroll: [0, at], focused: null, selection: null, resources: [], tiles: [] }
      await view.apply({ ...base, base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false, nodes: [
        { id: 'n1', kind: 'document', parent: null }, { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' }, { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'style', parent: 'n3', css }, { id: 'n5', kind: 'element', tag: 'body', parent: 'n2' },
        ...blocks.map(([id, parent, style]) => ({ id: ids.get(id), kind: 'element', tag: 'div', parent: ids.get(parent), attrs: { id, style } })),
      ] })
      for (let i = 0; i < 40 && !view.painted; i++) await wait(10)
      const seen = []; let sequence = 1
      for (const [id, style] of changes) {
        await view.apply({ ...base, base_sequence: sequence, sequence: ++sequence, reset: false, ops: [{ op: 'attr', id: ids.get(id), name: 'style', value: style }] })
        seen.push(view.frame.contentWindow.scrollY)
      }
      return seen
    }, { blocks, at, changes, css: css + root })
    assert.deepEqual(ours, expected)
  })
})

async function scrolling(t, { dpr = 1, at = 1000, native = true } = {}) {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const context = await browser.newContext({ viewport: { width: 800, height: 600 }, deviceScaleFactor: dpr })
  t.after(() => context.close())
  const page = await context.newPage()
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>*{margin:0}#pane{--mirror-frame-width:800px;--mirror-frame-height:600px;width:800px;height:600px}</style><div id="pane"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  if (!native) await page.evaluate(() => { CSS.supports = () => false })
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(async ({ blocks, css, dpr, at }) => {
    const sentActions = window.sentActions = []
    const view = window.view = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async action => { sentActions.push(action); return { accepted: true } })
    await view.ready()
    const ids = window.ids = new Map([['body', 'n5']]); blocks.forEach(([id], i) => ids.set(id, `n${10 + i}`))
    window.packetBase = { wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd', css_width: 800, css_height: 600, device_scale_factor: dpr, scroll: [0, at], focused: null, selection: null, resources: [], tiles: [] }
    window.packetSequence = 1
    await view.apply({ ...window.packetBase,
      base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false, nodes: [
        { id: 'n1', kind: 'document', parent: null }, { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' }, { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'style', parent: 'n3', css }, { id: 'n5', kind: 'element', tag: 'body', parent: 'n2' },
        ...blocks.map(([id, parent, style]) => ({ id: ids.get(id), kind: 'element', tag: 'div', parent: ids.get(parent), attrs: { id, style } })),
      ] })
    view.setInteractive?.(true)
    for (let i = 0; i < 40 && !view.painted; i++) await new Promise(resolve => setTimeout(resolve, 10))
  }, { blocks: single, css, dpr, at })
  await page.mouse.move(400, 300)
  return page
}
test('a wheel scroll goes its whole way when something above changes under it', async t => {
  const page = await scrolling(t)
  // A picture or font that arrives between two packets: the layout changes on the first frame of the scroll.
  await page.evaluate(() => {
    const { contentWindow: win, contentDocument: doc } = view.frame
    win.addEventListener('scroll', () => { if (win.scrollY > 1000) doc.getElementById('ad').style.height = '80px' })
  })
  await page.mouse.wheel(0, 120)
  await page.waitForTimeout(700)
  assert.equal(await page.evaluate(() => view.frame.contentWindow.scrollY), 1200)
})
// stripe: a number above that counts up for a moment left the page one pixel off.
test('something above that grows and shrinks again under a scroll leaves no pixel over', async t => {
  const page = await scrolling(t)
  await page.evaluate(() => {
    const { contentWindow: win, contentDocument: doc } = view.frame, ad = doc.getElementById('ad'), moves = window.moves = []
    const height = value => { const from = win.scrollY; ad.style.height = value; doc.body.getBoundingClientRect(); requestAnimationFrame(() => moves.push(win.scrollY - from)) }
    // The blocks at the top edge start at 994.4 and 1084.8 px, so Chrome counts 2.25 px once as three and once as two.
    let step = 0
    win.addEventListener('scroll', () => { if (step === 0) { step = 1; height('2.25px') } else if (step === 1 && win.scrollY > 1095) { step = 2; height('0') } })
  })
  await page.mouse.wheel(0, 120)
  await page.waitForTimeout(700)
  assert.equal(await page.evaluate(() => view.frame.contentWindow.scrollY), 1120)
  assert.equal(await page.evaluate(() => moves.length), 2)
})
test('a late picture on a page at rest is no scroll of the viewer', async t => {
  const page = await scrolling(t)
  await page.mouse.wheel(0, 120)
  await page.waitForTimeout(1500)
  const sent = await page.evaluate(async () => {
    const before = sentActions.length
    view.frame.contentDocument.getElementById('ad').style.height = '80px'
    await new Promise(resolve => setTimeout(resolve, 300))
    return { sent: sentActions.slice(before), y: view.frame.contentWindow.scrollY }
  })
  assert.deepEqual(sent, { sent: [], y: 1120 })
})
// dev.to: 245 transitions ran when its copy was shown, and the page moved with them.
test('a page whose stylesheet comes beside its elements starts no transition', async t => {
  const page = await scrolling(t)
  const running = await page.evaluate(async () => {
    const nodes = [
      { id: 'n1', kind: 'document', parent: null }, { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' }, { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
      { id: 'n4', kind: 'element', tag: 'style', parent: 'n3', css: '' }, { id: 'n5', kind: 'element', tag: 'body', parent: 'n2' }, { id: 'n6', kind: 'element', tag: 'input', parent: 'n5' },
    ]
    await view.apply({ wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'e', css_width: 800, css_height: 600, device_scale_factor: 1, scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
      base_sequence: null, sequence: 2, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false, nodes, ops: [{ op: 'css', id: 'n4', css: 'input{border:9px solid rgb(1,2,3);transition:all 5s}' }] })
    const input = view.frame.contentDocument.querySelector('input')
    return { transitions: input.getAnimations().length, border: getComputedStyle(input).borderTopWidth }
  })
  assert.deepEqual(running, { transitions: 0, border: '9px' })
})
// Row 2191: a fractional height change above that comes and goes across two spaced wheel notches
// (or between notches while scroll anchoring stays active) must not leave 1 px over or short.
for (const native of [true, false]) test(`row 2191: grow and shrink across two spaced wheel notches leaves no +1 px drift${native ? '' : ' (without native scroll anchoring)'}`, async t => {
  const page = await scrolling(t, { dpr: 1, at: 1000, native })
  const applyHeight = value => page.evaluate(async height => {
    const seq = window.packetSequence
    window.packetSequence = seq + 1
    const y = view.frame.contentWindow.scrollY
    await view.apply({ ...window.packetBase, base_sequence: seq, sequence: seq + 1, reset: false, scroll: [0, y], ops: [{ op: 'attr', id: window.ids.get('ad'), name: 'style', value: `height:${height}` }] })
    return [y, view.frame.contentWindow.scrollY]
  }, value)
  await page.mouse.wheel(0, 120)
  await page.waitForTimeout(30)
  const grow = await applyHeight('2.25px')
  await page.waitForTimeout(250) // first notch's glide finishes; scroll-anchoring window stays open
  await page.mouse.wheel(0, 120)
  await page.waitForTimeout(30)
  const shrink = await applyHeight('0')
  await page.waitForTimeout(450)
  const result = await page.evaluate(() => {
    const scrollTos = window.sentActions.filter(a => a.kind === 'scroll_to' && a.node_id === null)
    return { y: view.frame.contentWindow.scrollY, lastSentY: scrollTos.at(-1)?.y }
  })
  assert.equal(grow[1] - grow[0], 3, `expected +3 px rounded grow, got ${JSON.stringify(grow)}`)
  assert.equal(shrink[1] - shrink[0], -2, `expected -2 px rounded shrink, got ${JSON.stringify(shrink)}`)
  assert.equal(result.y, 1240)
  assert.equal(result.lastSentY, 1240)
})
test('row 2191: grow and shrink arriving between and after wheel notches at DPR 2 leaves no -1 px drift', async t => {
  const page = await scrolling(t, { dpr: 2, at: 900, native: true })
  const applyHeight = value => page.evaluate(async height => {
    const seq = window.packetSequence
    window.packetSequence = seq + 1
    const y = view.frame.contentWindow.scrollY
    await view.apply({ ...window.packetBase, base_sequence: seq, sequence: seq + 1, reset: false, scroll: [0, y], ops: [{ op: 'attr', id: window.ids.get('ad'), name: 'style', value: `height:${height}` }] })
    return [y, view.frame.contentWindow.scrollY]
  }, value)
  await page.mouse.wheel(0, 120) // 60 CSS px at DPR 2
  await page.waitForTimeout(220) // glide 1 finished, placeKept still true
  const grow = await applyHeight('2.25px')
  await page.mouse.wheel(0, 120) // another 60 CSS px at DPR 2
  await page.waitForTimeout(220) // glide 2 finished, placeKept still true
  await applyHeight('0')
  await page.waitForTimeout(200)
  const result = await page.evaluate(() => {
    const scrollTos = window.sentActions.filter(a => a.kind === 'scroll_to' && a.node_id === null)
    return { y: view.frame.contentWindow.scrollY, lastSentY: scrollTos.at(-1)?.y }
  })
  assert.equal(grow[1] - grow[0], 2, `expected +2 px rounded grow, got ${JSON.stringify(grow)}`)
  assert.equal(result.y, 1020)
  assert.equal(result.lastSentY, 1020)
})

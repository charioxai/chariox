// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 row 2099: a person who works with the keyboard keeps typing when the page copy gives way to video. The
// field that catches keys for the next copy held them for a minute and then dropped them, since no copy came.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  stdin: { contents: `export {startBrowserPage} from './kernel-browser/page-runtime.ts';export {bindBrowserCanvasInput} from './kernel-browser/canvas-text-input.ts';export {bindPageGestures} from './kernel-browser/page-gestures.ts';export {pageDragPoint} from './kernel/browser-mirror2-drag.ts';export {BrowserMirror2Renderer} from './kernel/browser-mirror2.ts';export {captureRecoveryTyping} from './kernel-browser/recovery-typing.ts';export {BrowserNavigationTransition} from './kernel-browser/page-navigation.ts'`, resolveDir: src('../src'), loader: 'ts' },
  bundle: true, format: 'iife', globalName: 'View', write: false, external: ['node:*'],
  plugins: [{ name: 'workspace', setup(b) {
    b.onResolve({ filter: /^@chariox\/kernel-transport\// }, args => ({ path: src(`../../kernel-transport/src/${args.path.split('/').slice(2).join('/')}.ts`) }))
  } }],
})

for (const elsewhere of [false, true]) test(`MP-08/MP-10 keys typed ${elsewhere ? 'in another field stay there' : 'on the page reach the video'} once it took over from the copy`, async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 } })
  await page.setContent('<!doctype html><input id="address"><div id="root" style="position:relative;width:600px;height:400px"><div id="wrap" style="position:absolute;inset:0"></div><canvas id="video" tabindex="0" hidden style="position:absolute;inset:0"></canvas></div>')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(() => {
    const container = document.getElementById('wrap'), canvas = document.getElementById('video')
    const frame = document.createElement('iframe'); container.append(frame)
    frame.contentDocument.body.innerHTML = '<input id="field">'
    const state = window.state = { sent: [], typed: [], errors: [], shows: [], mirrors: 0 }
    state.runtime = View.startBrowserPage({
      client: { localDaemonProtocolVersion: 1040, send: async () => ({}) }, binding: { tab_id: 't', generation: 1, device_scale_factor: 1 },
      container, canvas, onMode: mode => { state.mode = mode }, onError: message => { if (message) state.errors.push(message) }, onMirror() {}, transientFallbackRetryMs: 1500,
    }, {
      mirror: async () => { throw Error('v2 required') },
      mirror2: async (_t, _c, _b, handlers) => {
        state.mirrors++; state.handlers = handlers
        let copy = frame
        if (state.mirrors > 1) { copy = state.copy = document.createElement('iframe'); container.append(copy); copy.contentDocument.body.innerHTML = '<input id="field">'; copy.contentDocument.addEventListener('keydown', event => state.typed.push(event.key)) }
        return { renderer: { frame: copy, painted: true, documentId: 'd1', setInteractive(_on, focus) { if (focus) { copy.focus(); copy.contentDocument.getElementById('field').focus() } } }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} } },
      display: async () => { let closed = false; return { tabDisplay: true, viewport: { width: 600, height: 400 }, documentId: 'd1', park: async () => {},
        next: () => new Promise(resolve => state.shows.push(() => resolve(!closed))), input: async value => { state.sent.push(value) }, close: async () => { closed = true; for (const show of state.shows.splice(0)) show() } } },
    })
    View.bindBrowserCanvasInput(canvas, value => state.runtime.input(value), 1051, true)
  })
  await page.waitForFunction(() => window.state.handlers)
  await page.evaluate(() => {
    window.state.handlers.packet({ wire: 2, sequence: 1, document_id: 'd1', reset: true, snapshot_complete: true, css_width: 600, css_height: 400, scroll: [0, 0] })
    const frame = document.querySelector('#wrap iframe'); frame.focus(); frame.contentDocument.getElementById('field').focus()
  })
  if (elsewhere) await page.focus('#address')
  await page.evaluate(() => window.state.handlers.packet({ wire: 2, sequence: 2, fallback: 'byte_budget' }))
  await page.waitForFunction(() => window.state.shows.length > 0)
  if (!elsewhere) {
    await page.waitForFunction(() => document.activeElement?.dataset?.browserRecoveryTyping === '')
    await page.keyboard.press('a')
  }
  await page.evaluate(() => { for (const show of window.state.shows.splice(0)) show() })
  await page.waitForFunction(() => window.state.mode === 'video')
  await page.waitForTimeout(50)
  await page.keyboard.press('Enter'); await page.keyboard.press('b')
  await page.waitForTimeout(700)
  const out = await page.evaluate(() => ({ sent: window.state.sent, errors: window.state.errors, active: document.activeElement?.id, address: document.getElementById('address').value }))
  if (elsewhere) { assert.deepEqual(out.sent, []); assert.equal(out.active, 'address'); assert.equal(out.address, 'b') }
  else {
    assert.deepEqual(out.sent, [{ kind: 'key', key: 'a' }, { kind: 'key', key: 'Enter' }, { kind: 'key', key: 'b' }], 'as key presses: text alone reaches no page that listens for keys')
    assert.deepEqual(out.errors.filter(message => !message.startsWith('Reconnecting')), [])
  }
  // The copy fits again and replaces the video: the keyboard stays with the page, or with the field the person went to.
  await page.waitForFunction(() => window.state.mirrors > 1, undefined, { timeout: 5000 })
  await page.evaluate(() => window.state.handlers.packet({ wire: 2, sequence: 1, document_id: 'd1', reset: true, snapshot_complete: true, css_width: 600, css_height: 400, scroll: [0, 0], focused: 'n2' }))
  await page.waitForFunction(() => window.state.mode === 'mirror')
  await page.waitForTimeout(50)
  await page.keyboard.press('c')
  const back = await page.evaluate(() => ({ typed: window.state.typed, field: window.state.copy.contentDocument.getElementById('field').value, sent: window.state.sent.length, address: document.getElementById('address').value }))
  if (elsewhere) { assert.deepEqual(back.typed, []); assert.equal(back.address, 'bc') }
  else { assert.deepEqual(back.typed, ['c'], 'the key typed after the copy came back reaches the copy'); assert.equal(back.field, 'c'); assert.equal(back.sent, 3) }
  await page.evaluate(() => window.state.runtime.close())
})

// What a person does in the moment between the copy and the video: each press and key goes out once and in its order, to the
// video, or to the page copy when the video fails.
for (const outcome of ['the video comes', 'the video fails', 'the video dies before it names its page']) test(`MP-08/MP-10 a click and keys between the copy and the video arrive once, in order: ${outcome}`, async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 } })
  await page.setContent('<!doctype html><style>iframe{width:600px;height:400px;border:0}</style><div id="root" style="position:relative;width:600px;height:400px"><div id="wrap" style="position:absolute;inset:0"></div><canvas id="video" tabindex="0" hidden style="position:absolute;inset:0;width:600px;height:400px"></canvas></div>')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(outcome => {
    crypto.randomUUID ??= () => `id-${Math.random()}` // this blank page is no secure context
    const container = document.getElementById('wrap'), canvas = document.getElementById('video'), body = '<body style="margin:0"><button id="go" style="position:absolute;left:100px;top:50px;width:80px;height:30px">Go</button><input id="field" style="position:absolute;left:100px;top:200px"></body>'
    const state = window.state = { sent: [], typed: [], errors: [], shows: [], copies: 0, comes: false }
    state.runtime = View.startBrowserPage({
      client: { localDaemonProtocolVersion: 1040, send: async request => { const command = request.KernelBrowser?.command; if (command?.op === 'mirror_input') state.typed.push(command.action); return {} } }, binding: { tab_id: 't', generation: 1, device_scale_factor: 1 },
      container, canvas, onMode: mode => { state.mode = mode }, onError: message => { if (message) state.errors.push(message) }, onMirror() {}, transientFallbackRetryMs: 1200, mirrorRetryMs: 20,
    }, {
      mirror: async () => { throw Error('v2 required') },
      mirror2: async (_t, _c, _b, handlers) => {
        const frame = document.createElement('iframe'); container.append(frame); frame.contentDocument.write(body); frame.contentDocument.close()
        state.copies++; state.handlers = handlers; state.frame = frame
        const node = locator => frame.contentDocument.getElementById(locator.id)
        return { renderer: { frame, painted: true, documentId: 'd1', resolve: locator => node(locator) ? 'node-' + locator.id : null, setInteractive() {} }, close: async options => { if (options?.preserveFrame) frame.inert = true; else frame.remove() }, input: async () => {}, synchronize: async () => {}, wake() {} }
      },
      display: async () => {
        if (!state.comes) await new Promise(resolve => { state.come = () => { state.comes = true; resolve() } })
        if (outcome === 'the video fails') throw Object.assign(Error('no video'), { code: 'local_transport_error' })
        let closed = false
        return { tabDisplay: true, viewport: { width: 1200, height: 800 }, documentId: outcome === 'the video comes' ? 'd1' : undefined, park: async () => {},
          next: () => closed ? Promise.reject(Error('closed')) : new Promise(resolve => setTimeout(() => resolve(true), 20)), input: async value => { state.sent.push(value) }, close: async () => { closed = true } }
      },
    })
    View.bindBrowserCanvasInput(canvas, value => state.runtime.input(value), 1051, true)
  }, outcome)
  await page.waitForFunction(() => window.state.handlers)
  const packet = sequence => page.evaluate(sequence => window.state.handlers.packet({ wire: 2, sequence, tab_id: 't', generation: 1, subscription_id: `s${window.state.copies}`, document_id: 'd1', reset: true, snapshot_complete: true, css_width: 600, css_height: 400, scroll: [0, 0] }), sequence)
  await packet(1)
  await page.evaluate(() => { const frame = window.state.frame; frame.focus(); frame.contentDocument.getElementById('field').focus(); window.state.handlers.packet({ wire: 2, sequence: 2, fallback: 'byte_budget' }) })
  await page.waitForFunction(() => window.state.come && document.activeElement?.dataset?.browserRecoveryTyping === '')
  await page.keyboard.press('a'); await page.mouse.click(110, 60); await page.keyboard.press('Shift+B')
  const box = await page.evaluate(() => { const r = document.getElementById('root').getBoundingClientRect(); return [r.left, r.top] })
  await page.evaluate(() => window.state.come())
  if (outcome === 'the video comes') {
    await page.waitForFunction(() => window.state.sent.length >= 3, undefined, { timeout: 3000 })
    await page.keyboard.press('c'); await page.waitForTimeout(100)
    const out = await page.evaluate(() => ({ sent: window.state.sent, typed: window.state.typed, errors: window.state.errors }))
    assert.deepEqual(out.sent, [{ kind: 'key', key: 'a' }, { kind: 'click', x: (110 - box[0]) * 2, y: (60 - box[1]) * 2 }, { kind: 'key', key: 'B' }, { kind: 'key', key: 'c' }])
    assert.deepEqual(out.typed, [])
  } else {
    await page.waitForFunction(() => window.state.copies > 1, undefined, { timeout: 5000 })
    await packet(1)
    await page.waitForFunction(() => window.state.typed.length >= 3, undefined, { timeout: 4000 }).catch(() => {})
    await page.waitForTimeout(600)
    const out = await page.evaluate(() => ({ sent: window.state.sent, typed: window.state.typed, errors: window.state.errors, mode: window.state.mode }))
    assert.deepEqual(out.typed.map(action => action.kind === 'click' ? action.kind + ' ' + action.node_id : action.key), ['a', 'click node-go', 'B'], JSON.stringify(out))
    assert.deepEqual(out.typed.filter(action => action.kind === 'click').map(action => [Math.round(action.x), Math.round(action.y)]), [[110 - box[0] - 100, 60 - box[1] - 50]])
    assert.deepEqual(out.sent, []); assert.deepEqual(out.errors.filter(message => /not delivered|dropped/.test(message)), [])
  }
  await page.evaluate(() => window.state.runtime.close())
})

// The view changes under a pressed button: the browser gives no click when the button came down on one surface and up on another.
// The press began on what the person saw, so it is a click there, once.
for (const end of ['click', 'drag', 'embedded']) for (const swap of ['held copy to video', 'held copy to the next copy', 'copy to held copy', 'copy to video', 'copy to video with the copy still under it', 'video to copy'].filter(swap => end !== 'embedded' || swap.startsWith('copy'))) test(`MP-08/MP-10 a button held while the view changes from ${swap} ${end === 'drag' ? 'and moved is no click' : end === 'click' ? 'is one click' : 'in an embedded frame is one click there'}`, async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 } })
  await page.setContent('<!doctype html><style>iframe{position:absolute;inset:0;width:600px;height:400px;border:0}</style><div id="root" style="position:relative;width:600px;height:400px"><div id="wrap" style="position:absolute;inset:0"></div><canvas id="video" tabindex="0" hidden style="position:absolute;inset:0;width:600px;height:400px"></canvas></div>')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  const fails = swap === 'held copy to the next copy', toVideo = swap.includes('to video'), stays = swap.endsWith('under it')
  await page.evaluate(({ fails, stays, embedded }) => {
    crypto.randomUUID ??= () => `id-${Math.random()}` // this blank page is no secure context
    const container = document.getElementById('wrap'), canvas = document.getElementById('video'), body = '<body style="margin:0"><button id="go" style="position:absolute;left:100px;top:50px;width:80px;height:30px">Go</button></body>'
    const state = window.state = { sent: [], typed: [], live: 0, errors: [], copies: 0 }
    state.runtime = View.startBrowserPage({
      client: { localDaemonProtocolVersion: 1040, send: async request => { const command = request.KernelBrowser?.command; if (command?.op === 'mirror_input') state.typed.push(command.action); return {} } }, binding: { tab_id: 't', generation: 1, device_scale_factor: 1 },
      container, canvas, onMode: mode => { state.mode = mode }, onError: message => { if (message) state.errors.push(message) }, onMirror() {}, transientFallbackRetryMs: 600, mirrorRetryMs: 20,
    }, {
      mirror: async () => { throw Error('v2 required') },
      mirror2: async (_t, _c, _b, handlers) => {
        const frame = document.createElement('iframe'); container.append(frame); frame.contentDocument.write(body); frame.contentDocument.close()
        state.copies++; state.handlers = handlers; state.frame = frame
        const pages = [frame.contentDocument]
        if (embedded) {
          const inner = frame.contentDocument.createElement('iframe'); inner.style.cssText = 'position:absolute;left:80px;top:40px;width:200px;height:100px;border:3px solid;padding:2px'
          frame.contentDocument.body.append(inner); inner.contentDocument.write('<body style="margin:0"><button style="width:190px;height:90px">In</button></body>'); inner.contentDocument.close(); pages.push(inner.contentDocument)
        }
        let pressedAt
        for (const doc of pages) {
          doc.addEventListener('pointerdown', event => { pressedAt = { ...View.pageDragPoint(doc, frame, event.clientX, event.clientY), screenX: event.screenX, screenY: event.screenY, view: doc.defaultView } })
          doc.addEventListener('pointerup', () => { pressedAt = undefined })
          doc.addEventListener('click', () => { if (!frame.inert) state.live++ })
        }
        const node = locator => frame.contentDocument.getElementById(locator.id)
        return { renderer: { frame, painted: true, documentId: 'd1', get pressedAt() { return frame.isConnected ? pressedAt : undefined }, resolve: locator => node(locator) ? 'node-' + locator.id : null, setInteractive() {} }, close: async options => { if (options?.preserveFrame) frame.inert = true; else if (!stays) frame.remove() }, input: async () => {}, synchronize: async () => {}, wake() {} }
      },
      display: async () => {
        if (!state.comes) await new Promise(resolve => { state.come = () => { state.comes = true; resolve() } })
        if (fails) throw Object.assign(Error('no video'), { code: 'local_transport_error' })
        let closed = false
        return { tabDisplay: true, viewport: { width: 1200, height: 800 }, documentId: 'd1', park: async () => {},
          next: () => closed ? Promise.reject(Error('closed')) : new Promise(resolve => setTimeout(() => resolve(true), 20)), input: async value => { state.sent.push(value) }, close: async () => { closed = true } }
      },
    })
    View.bindBrowserCanvasInput(canvas, value => state.runtime.input(value), 1051, true)
    View.bindPageGestures(canvas, value => state.runtime.input(value), () => state.runtime.viewport ?? null, true)
  }, { fails, stays, embedded: end === 'embedded' })
  await page.waitForFunction(() => window.state.handlers)
  const packet = () => page.evaluate(() => window.state.handlers.packet({ wire: 2, sequence: 1, tab_id: 't', generation: 1, subscription_id: `s${window.state.copies}`, document_id: 'd1', reset: true, snapshot_complete: true, css_width: 600, css_height: 400, scroll: [0, 0] }))
  const held = async () => { await page.evaluate(() => window.state.handlers.packet({ wire: 2, sequence: 2, fallback: 'byte_budget' })); await page.waitForFunction(() => window.state.come && window.state.frame.inert) }
  const video = async () => { await page.evaluate(() => window.state.come()); await page.waitForFunction(() => window.state.mode === 'video' && !document.getElementById('video').hidden) }
  const nextCopy = async () => { await page.waitForFunction(() => window.state.copies > 1, undefined, { timeout: 5000 }); await packet(); await page.waitForFunction(() => window.state.mode === 'mirror' && document.getElementById('video').hidden) }
  await packet()
  if (swap.startsWith('held')) await held()
  if (swap.startsWith('video')) { await held(); await video() }
  const box = await page.evaluate(() => { const r = document.getElementById('root').getBoundingClientRect(); return [r.left, r.top] })
  await page.mouse.move(130, 70); await page.mouse.down()
  if (swap.startsWith('copy')) await held()
  if (toVideo) await video()
  if (swap === 'held copy to the next copy') { await page.evaluate(() => window.state.come()); await nextCopy() }
  if (swap === 'video to copy') await nextCopy()
  if (end === 'drag') await page.mouse.move(330, 90, { steps: 4 })
  await page.mouse.up()
  if (swap === 'copy to held copy') { await page.waitForTimeout(50); await video() }
  await page.waitForTimeout(700)
  const out = await page.evaluate(() => ({ sent: window.state.sent, typed: window.state.typed, live: window.state.live, errors: window.state.errors.filter(message => /not delivered|dropped/.test(message)) }))
  const x = 130 - box[0], y = 70 - box[1]
  if (end === 'drag') assert.deepEqual(out, { sent: [], typed: [], live: 0, errors: [] })
  else if (toVideo || swap === 'copy to held copy') assert.deepEqual(out, { sent: [{ kind: 'click', x: x * 2, y: y * 2 }], typed: [], live: 0, errors: [] })
  else {
    assert.deepEqual(out.typed.map(action => [action.kind, action.node_id, Math.round(action.x), Math.round(action.y)]), [['click', 'node-go', x - 100, y - 50]], JSON.stringify(out))
    assert.deepEqual({ ...out, typed: [] }, { sent: [], typed: [], live: 0, errors: [] })
  }
  // The next press is an ordinary one again.
  const before = out.sent.length
  if (toVideo) { await page.mouse.click(130, 70); await page.waitForTimeout(100); assert.equal(await page.evaluate(() => window.state.sent.length), before + 1) }
  await page.evaluate(() => window.state.runtime.close())
})

// The same with the page copy's own renderer: a button in an embedded frame at 300,400, and a link where its place counted from
// the frame's corner would fall on the page.
for (const now of ['on the held copy', 'under the video', 'on a copy that failed by itself']) for (const inside of [true, false]) for (const end of ['click', 'drag']) test(`MP-08/MP-10 a button held ${inside ? 'in an embedded frame of' : 'on'} the page copy ${end === 'drag' ? 'and dragged is no click' : 'is one click on it'}, ${now}`, async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 } })
  await page.setContent('<!doctype html><style>body{margin:0}#pane,#pane iframe,#cover{position:absolute;left:0;top:0;width:800px;height:600px;border:0}</style><div id="root"><div id="pane" style="--mirror-frame-width:800px;--mirror-frame-height:600px"></div><canvas id="cover" hidden></canvas></div>')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(async () => {
    const pane = document.getElementById('pane'), state = window.state = { held: [], live: [] }
    const renderer = state.renderer = new View.BrowserMirror2Renderer(pane, async action => { state.live.push(action.kind); return { accepted: true } })
    await renderer.ready()
    const element = (id, tag, parent, style) => ({ id, kind: 'element', tag, parent, ...(style ? { attrs: { style } } : {}) })
    await renderer.apply({ wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1', css_width: 800, css_height: 600, device_scale_factor: 1, scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
      base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false, nodes: [
        { id: 'n1', kind: 'document', parent: null }, element('n2', 'html', 'n1'), element('n3', 'head', 'n2'), element('n4', 'body', 'n2', 'margin:0'),
        element('n5', 'button', 'n4', 'position:absolute;left:0;top:0;width:200px;height:100px'),
        { id: 'n6', kind: 'frame', tag: 'iframe', parent: 'n4', attrs: { style: 'position:absolute;left:300px;top:400px;width:300px;height:150px;border:0' } },
        { id: 'n7', kind: 'document', parent: 'n6' }, element('n8', 'html', 'n7'), element('n9', 'head', 'n8'), element('n10', 'body', 'n8', 'margin:0'),
        element('n11', 'button', 'n10', 'position:absolute;left:0;top:0;width:100px;height:40px'),
      ] })
    renderer.setInteractive(true)
  })
  await page.waitForFunction(() => window.state.renderer.frame.contentDocument.querySelector('iframe')?.contentDocument.querySelector('button'))
  await page.waitForTimeout(100)
  const [x, y] = inside ? [320, 410] : [40, 30]
  await page.mouse.move(x, y); await page.mouse.down()
  await page.evaluate(now => {
    const { renderer, held } = window.state
    // A copy that fails with an error of its own is closed before the view hears of it.
    const failed = now === 'on a copy that failed by itself'
    if (failed) renderer.close({ preserveFrame: true })
    const off = View.captureRecoveryTyping(renderer.frame, document.getElementById('pane'), (action, pin, at, page) => {
      const place = pin?.(locator => JSON.stringify(locator))
      held.push({ kind: action.kind, at: at && [Math.round(at.x * 800), Math.round(at.y * 600)], id: place?.node_id })
    }, { page: () => 'd1', pressedAt: () => renderer.pressedAt })
    window.state.live.length = 0
    if (!failed) renderer.close({ preserveFrame: true })
    renderer.frame.inert = true
    if (now === 'under the video') { document.getElementById('cover').hidden = false; off() }
  }, now)
  if (end === 'drag') await page.mouse.move(x + 200, y, { steps: 5 })
  await page.mouse.up(); await page.waitForTimeout(100)
  const { held, live } = await page.evaluate(() => ({ held: window.state.held, live: window.state.live }))
  assert.deepEqual(live, [])
  assert.deepEqual(held.map(({ kind, at }) => [kind, at]), end === 'drag' ? [] : [['click', [x, y]]], JSON.stringify(held))
  if (end === 'click') assert.equal(/"scope":"frame"/.test(held[0].id), inside, 'the button that was pressed: ' + held[0].id)
})

// After a navigation the video shows first and the copy takes over. A person who typed or scrolled with the keyboard on the
// video keeps it: in the page's focused field, or in the page itself when no field has the focus.
for (const at of ['a field', 'no field', 'the address']) test(`MP-08/MP-10 the keyboard goes with the page when the copy replaces a navigation's video: ${at} has the focus`, async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 } })
  await page.setContent('<!doctype html><input id="address"><div id="wrap"><iframe></iframe></div><canvas id="video" tabindex="0" hidden></canvas>')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(at => {
    const container = document.getElementById('wrap'), canvas = document.getElementById('video'), frame = container.querySelector('iframe')
    frame.contentDocument.body.innerHTML = '<input id="field">'
    const state = window.state = { typed: [], sent: [] }, ready = new Promise(resolve => { window.hand = () => resolve(true) })
    frame.contentDocument.addEventListener('keydown', event => state.typed.push(event.code))
    const renderer = { frame, documentId: 'd2', viewportFilled: () => true, viewportPlaced: () => true, readyForHandover: () => ready, handover: focus => { if (focus && at === 'a field') frame.contentDocument.getElementById('field').focus() } }
    const packet = { document_id: 'd2', sequence: 1, css_width: 600, css_height: 400, snapshot_complete: true }
    const shown = [true]
    state.nav = new View.BrowserNavigationTransition({ canvas, container, mirror: () => ({ renderer, synchronize: async () => packet }), video() { state.video = true }, mirrorPaint() { state.painted = true }, diagnostic() {},
      attach: async () => ({ tabDisplay: true, documentId: 'd2', viewport: { width: 600, height: 400 }, park: async () => {}, next: () => shown.length ? Promise.resolve(shown.pop()) : new Promise(resolve => { state.last = resolve }), input: async value => { state.sent.push(value) }, close: async () => { state.last?.(false) } }) })
    View.bindBrowserCanvasInput(canvas, value => { void state.nav.input(value) }, 1051, true)
    state.nav.begin(packet); state.nav.packet(packet)
  }, at)
  await page.waitForFunction(() => window.state.video)
  await page.focus(at === 'the address' ? '#address' : '#video')
  await page.keyboard.press('ArrowDown')
  await page.evaluate(() => window.hand()); await page.waitForFunction(() => window.state.painted)
  await page.keyboard.press('Space'); await page.keyboard.press('ArrowDown')
  const out = await page.evaluate(() => ({ typed: window.state.typed, sent: window.state.sent.length, address: document.getElementById('address').value }))
  if (at === 'the address') assert.deepEqual(out, { typed: [], sent: 0, address: ' ' })
  else assert.deepEqual(out, { typed: ['Space', 'ArrowDown'], sent: 1, address: '' }, 'the keys after the change reach the page')
  await page.evaluate(() => { void window.state.nav.close(); window.state.last?.(false) })
})

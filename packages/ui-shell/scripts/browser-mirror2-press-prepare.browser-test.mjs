// SPDX-License-Identifier: AGPL-3.0-only
// Row 1448: at button down the kernel's page gets the pointer's place as an ordinary hover, so a click after it finds the
// place looked up already. It presses nothing: a press that becomes a drag, a text selection or a release elsewhere sends no click.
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

test('row 1448 a press sends the pointer place first and only a real click clicks', { timeout: 30_000 }, async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true, args: ['--disable-dev-shm-usage'] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>body{margin:0}</style><div id="pane" style="width:800px;height:600px"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(async () => {
    window.sent = []
    const r = window.r = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async action => { sent.push(action); return { accepted: true } })
    await r.ready()
    const box = top => ({ style: `position:absolute;left:20px;top:${top}px;width:300px;height:40px;margin:0;font:20px sans-serif` })
    await r.apply({
      wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd1',
      css_width: 800, css_height: 600, device_scale_factor: 1,
      scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
      base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false,
      nodes: [
        { id: 'n1', kind: 'document', parent: null },
        { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
        { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
        { id: 'n4', kind: 'element', tag: 'body', parent: 'n2' },
        { id: 'n5', kind: 'element', tag: 'button', parent: 'n4', attrs: box(20) },
        { id: 'n6', kind: 'element', tag: 'button', parent: 'n4', attrs: box(100) },
        { id: 'n7', kind: 'element', tag: 'p', parent: 'n4', attrs: box(200) },
        { id: 'n8', kind: 'text', parent: 'n7', text: 'Some words to select here' },
      ],
    })
  })
  await page.waitForFunction(() => window.r.acceptsInput, undefined, { timeout: 5000 })
  const frame = await (await page.waitForSelector('#pane iframe')).boundingBox()
  const at = (x, y) => [frame.x + x, frame.y + y], wait = ms => new Promise(resolve => setTimeout(resolve, ms))
  // Straight to the browser: with a button held, Playwright's own mouse waits for a timer inside every frame, and the copy's frame runs no scripts.
  const cdp = await page.context().newCDPSession(page); let pointer = [0, 0], held = false
  const event = (type, extra = {}) => cdp.send('Input.dispatchMouseEvent', { type, x: pointer[0], y: pointer[1], button: held || type !== 'mouseMoved' ? 'left' : 'none', buttons: held ? 1 : 0, ...extra })
  const mouse = {
    move: async (x, y, { steps = 1 } = {}) => { const [x0, y0] = pointer; for (let i = 1; i <= steps; i++) { pointer = [x0 + (x - x0) * i / steps, y0 + (y - y0) * i / steps]; await event('mouseMoved') } },
    down: () => { held = true; return event('mousePressed', { clickCount: 1 }) },
    up: () => { held = false; return event('mouseReleased', { clickCount: 1 }) },
  }
  // everything sent since the last look, without what only follows the pointer's way there
  const sent = () => page.evaluate(() => window.sent.splice(0).map(a => a.kind === 'move' ? `move ${a.node_id} ${a.x},${a.y}` : a.kind === 'click' ? `click ${a.node_id} ${a.button ?? 'left'}` : a.kind))
  const clicks = list => list.filter(a => a.startsWith('click'))

  // A resting pointer, a press of 80 ms: the place goes at the press, the click only at the release.
  await mouse.move(...at(50, 40)); await wait(80); await sent()
  await mouse.down(); await wait(80)
  assert.deepEqual(await sent(), ['move n5 30,20'])
  await mouse.up(); await wait(50)
  assert.deepEqual(await sent(), ['click n5 left'])

  // The pointer comes and presses at once: the click still names its own place and comes last.
  await mouse.move(...at(60, 120)); await mouse.down(); await mouse.up(); await wait(50)
  const quick = await sent()
  assert.equal(quick.at(-1), 'click n6 left'); assert.deepEqual(clicks(quick), ['click n6 left'])

  // Let go on another button: a drag as before, no click.
  await mouse.move(...at(50, 40)); await wait(80); await mouse.down(); await wait(30); await mouse.move(...at(50, 120), { steps: 4 }); await mouse.up(); await wait(50)
  assert.deepEqual(clicks(await sent()), [])

  // A resting pointer on text: the same as on a button.
  await mouse.move(...at(30, 215)); await wait(80); await sent(); await mouse.down(); await wait(80)
  assert.deepEqual((await sent()).map(a => a.split(' ')[0]), ['move'])
  await mouse.up(); await wait(50); assert.equal(clicks(await sent()).length, 1)

  // Text selected with the mouse: no click.
  await mouse.move(...at(30, 215)); await wait(80); await mouse.down(); await wait(30); await mouse.move(...at(200, 215), { steps: 6 }); await mouse.up(); await wait(80)
  assert.deepEqual(clicks(await sent()), [])
  await page.evaluate(() => window.r.close())
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-09/MP-10/MP-11. Check ordered local scrolling and forwarded input with real wheel notches.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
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

// Run in an isolated xvfb-run display. CDP pixel events do not start a real notch animation.
for (const dpr of [1, 2]) test(`an in-flight wheel transfers once at DPR ${dpr}`, async t => {
  assert.ok(process.env.XAUTHORITY?.includes('xvfb-run'), 'use xvfb-run with a private display')
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE, headless: false,
    args: ['--window-position=0,0', '--window-size=980,940', '--force-device-scale-factor=' + dpr],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 950, height: 800 }, deviceScaleFactor: dpr })
  await page.setContent('<style>*{margin:0}#pane{height:800px;width:950px}</style><div id="pane"></div>')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(async () => {
    const r = window.renderer = new Mirror.BrowserMirror2Renderer(document.querySelector('#pane'), async action => {
      if (action.kind === 'scroll_to') sent.push(action.y)
      if (action.kind === 'scroll') sent.push(['forward', action.delta_y])
      return { accepted: true } // The remote handler consumes the event without scrolling.
    })
    await r.ready()
    window.load = async mode => {
      window.sent = []
      window.mid = null
      const packet = {
        wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: mode,
        css_width: 950, css_height: 800, device_scale_factor: devicePixelRatio,
        scroll: [0, 0], focused: null, selection: null, resources: [], tiles: [],
      }
      await r.apply({
        ...packet, base_sequence: null, sequence: 1, reset: true, snapshot_complete: true,
        root: 'n1', page_wheel: false, nodes: [
          { id: 'n1', kind: 'document', parent: null },
          { id: 'n2', kind: 'element', tag: 'html', parent: 'n1' },
          { id: 'n3', kind: 'element', tag: 'head', parent: 'n2' },
          { id: 'n4', kind: 'element', tag: 'body', parent: 'n2' },
          { id: 'n5', kind: 'element', tag: 'div', parent: 'n4', attrs: { style: 'height:4000px' } },
        ],
      })
      if (mode === 'ordinary') return
      const marker = { op: 'attr', id: 'n5', name: 'chariox-wheel', value: '1' }
      const tile = { op: 'children', id: 'n4', children: ['n6'], nodes: [
        { id: 'n6', kind: 'tile', tag: 'canvas', reason: 'canvas', parent: 'n4', size: [900, 4000],
          attrs: { style: 'display:block;width:900px;height:4000px' } },
      ] }
      r.frame.contentWindow.addEventListener('wheel', () => setTimeout(async () => {
        const y = r.frame.contentWindow.scrollY
        await r.apply({
          ...packet, base_sequence: 1, sequence: 2, reset: false, page_wheel: mode === 'page',
          ops: mode === 'page' ? [] : [mode === 'tile' ? tile : marker],
        })
        window.mid = y
      }, 35), { once: true })
    }
  })
  const wheel = () => execFileSync('xdotool', ['click', '--delay', '1', '5'])
  execFileSync('xdotool', ['mousemove', String(220 * dpr), String(300 * dpr)])
  for (const mode of ['marker', 'page', 'tile']) await t.test(mode, async () => {
    await page.evaluate(mode => load(mode), mode)
    await page.mouse.move(220, 220)
    await page.waitForTimeout(250)
    wheel()
    await page.waitForFunction(() => window.mid !== null, null, { timeout: 1500 })
    await page.waitForTimeout(35)
    wheel()
    await page.waitForTimeout(550)
    const result = await page.evaluate(() => ({ mid, y: renderer.frame.contentWindow.scrollY, sent }))
    assert.ok(result.mid > 0 && result.mid < 120, 'the first step must be in flight')
    assert.deepEqual(result.sent.slice(-2), [120, ['forward', 120]], JSON.stringify(result))
    assert.equal(result.sent.filter(Array.isArray).length, 1)
    assert.equal(result.y, 120)
  })
  await t.test('a notch finishes without a lingering tail in both directions', async () => {
    await page.evaluate(() => load('ordinary'))
    await page.mouse.move(220, 220)
    await page.waitForTimeout(250)
    for (const [button, endpoint] of [['5', 120], ['4', 0]]) {
      await page.evaluate(() => {
        window.position = null
        const view = renderer.frame.contentWindow
        const initial = view.scrollY
        view.addEventListener('wheel', () => {
          window.firstStep = Math.abs(view.scrollY - initial)
          setTimeout(() => { window.position = renderer.frame.contentWindow.scrollY }, 260)
        }, { once: true })
      })
      execFileSync('xdotool', ['click', '--delay', '1', button])
      await page.waitForFunction(() => window.position !== null, null, { timeout: 1500 })
      assert.equal(await page.evaluate(() => window.position), endpoint)
      // Direct Chrome begins a 120 px notch at 2–2.5 CSS px on the matched Linux displays.
      const firstStep = await page.evaluate(() => window.firstStep)
      assert.ok(firstStep > 0 && firstStep <= 4, `expected a small immediate step, got ${firstStep}`)
    }
  })
  await t.test('reversing a moving notch returns to the start without bouncing', async () => {
    await page.evaluate(() => load('ordinary'))
    await page.mouse.move(220, 220)
    await page.waitForTimeout(250)
    await page.evaluate(() => {
      const view = renderer.frame.contentWindow
      window.reversal = []
      const sample = () => {
        reversal.push(view.scrollY)
        if (reversal.length < 28) requestAnimationFrame(sample)
      }
      view.addEventListener('wheel', event => {
        if (event.deltaY < 0) sample()
      })
    })
    wheel()
    await page.waitForTimeout(82)
    execFileSync('xdotool', ['click', '--delay', '1', '4'])
    await page.waitForFunction(() => window.reversal.length === 28, null, { timeout: 3000 })
    const { steps, writes } = await page.evaluate(() => ({ steps: reversal, writes: sent }))
    assert.ok(steps[0] > 0 && steps[0] < 120, 'reverse during the first notch')
    assert.ok(steps.every((y, i) => !i || y <= steps[i - 1]), JSON.stringify(steps))
    assert.equal(steps.at(-1), 0)
    assert.ok(writes.every(Number.isFinite), 'both notches remain local')
    assert.equal(writes.at(-1), 0)
    assert.equal(writes.indexOf(0), writes.length - 1, 'no late writes after returning')
  })
  await page.evaluate(() => renderer.close())
})

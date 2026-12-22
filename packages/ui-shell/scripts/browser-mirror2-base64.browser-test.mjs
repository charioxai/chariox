// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: mirror2 resource/tile/packet base64 decoding must avoid per-byte callback allocations
// (`Uint8Array.from(atob(data), c => c.charCodeAt(0))`) while preserving exact byte parity.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Mirror2', write: false,
})

test('Row 1449: BrowserMirror2Renderer.apply() decodes large base64 resources rapidly without per-byte Uint8Array.from callback overhead', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/opt/brux-r3-chrome/chrome-linux64/chrome',
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><style>html,body{margin:0}#host{width:800px;height:600px}#host iframe{width:800px;height:600px;border:0}</style><body><div id="host"></div></body>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const host = document.getElementById('host')
    const renderer = new Mirror2.BrowserMirror2Renderer(host, async () => ({ accepted: true }))
    await renderer.ready()

    // Build a 512 KB payload with all 256 byte values repeated so SHA-256 digest verification
    // proves byte-for-byte decoding parity through the real BrowserMirror2Renderer.apply() path.
    const raw = new Uint8Array(512 * 1024)
    for (let i = 0; i < raw.length; i++) raw[i] = i & 255
    let bin = ''
    for (let i = 0; i < raw.length; i += 32768) bin += String.fromCharCode(...raw.subarray(i, i + 32768))
    const b64 = btoa(bin)
    const digest = [...new Uint8Array(await crypto.subtle.digest('SHA-256', raw))].map(b => b.toString(16).padStart(2, '0')).join('')

    const basePacket = {
      wire: 2,
      subscription_id: 's1',
      tab_id: 't1',
      generation: 1,
      document_id: 'doc-b64',
      css_width: 800,
      css_height: 600,
      device_scale_factor: 1,
      scroll: [0, 0],
      focused: null,
      selection: null,
      tiles: [],
      page_wheel: false,
    }

    await renderer.apply({
      ...basePacket,
      reset: true,
      snapshot_complete: true,
      root: 'n1',
      sequence: 1,
      base_sequence: null,
      resources: [],
      nodes: [
        { id: 'n1', parent: null, kind: 'document' },
        { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
        { id: 'n3', parent: 'n2', kind: 'element', tag: 'head' },
        { id: 'n4', parent: 'n2', kind: 'element', tag: 'body' },
      ],
    })

    // Spy on Uint8Array.from to prove we no longer allocate per-byte callback frames during apply()
    let uint8FromCalls = 0
    const origFrom = Uint8Array.from
    Uint8Array.from = function (...args) { uint8FromCalls++; return origFrom.apply(this, args) }

    const resources = Array.from({ length: 8 }, (_, idx) => ({
      key: `r${idx + 1}`,
      resource_id: digest,
      mime_type: 'image/png',
      data_base64: b64,
    }))
    const t0 = performance.now()
    await renderer.apply({
      ...basePacket,
      reset: false,
      sequence: 2,
      base_sequence: 1,
      resources,
      ops: [],
    })
    const applyMs = performance.now() - t0
    Uint8Array.from = origFrom

    // Also verify invalid base64 still throws cleanly
    let invalidThrew = false
    try {
      await renderer.apply({
        ...basePacket,
        reset: false,
        sequence: 3,
        base_sequence: 2,
        resources: [{ key: 'r99', resource_id: digest, mime_type: 'image/png', data_base64: '!!!invalid!!!' }],
        ops: [],
      })
    } catch { invalidThrew = true }

    renderer.close()
    return { applyMs, uint8FromCalls, invalidThrew, hasFromBase64: typeof Uint8Array.fromBase64 === 'function' }
  })

  assert.equal(out.uint8FromCalls, 0, `expected 0 Uint8Array.from per-byte callback calls during apply(), got ${JSON.stringify(out)}`)
  assert.equal(out.invalidThrew, true, `expected invalid base64 to throw, got ${JSON.stringify(out)}`)
  assert.ok(out.applyMs < 200, `expected 4MB resource batch decode+hash under 200ms, got ${JSON.stringify(out)}`)
})

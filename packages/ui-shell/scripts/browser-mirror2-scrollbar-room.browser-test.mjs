// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: the copy of a page is exactly as wide as the page itself. The kernel's browser measures the room its scrollbar takes and the
// real renderer lays the copy out beside it, for every way a page can ask for a scrollbar.
import assert from 'node:assert/strict'
import { mkdtemp, rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import { constants, inflateRawSync } from 'node:zlib'
import { KernelBrowserHost } from '../../../apps/kernel/slice-linux-docker/docker/kernel-browser-host.mjs'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2.ts')], alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Mirror', write: false,
})

const pages = {
  plain: '',
  stable: 'html{scrollbar-gutter:stable}',
  bothEdges: 'html{scrollbar-gutter:stable both-edges;background:#123}',
  onlyWide: '@media (min-width:900px){html{scrollbar-gutter:stable}}',
  onlyNarrow: '@media (max-width:899px){html{scrollbar-gutter:stable}}',
  skinned: 'html{scrollbar-gutter:stable}::-webkit-scrollbar{width:7px}::-webkit-scrollbar-thumb{background:#999}',
  bodySkin: 'html{overflow-y:scroll}body::-webkit-scrollbar{width:9px}',
  hidden: 'html{scrollbar-width:none;scrollbar-gutter:stable}',
  hiddenAcross: '::-webkit-scrollbar{width:12px;height:0}',
  thinInside: '.box{height:90px;overflow:auto;scrollbar-width:thin}',
  skinInside: '.box{height:90px;overflow:auto}.box::-webkit-scrollbar{width:11px}',
}
const text = '<p>' + 'Words that wrap where the page is as wide as it says it is. '.repeat(30) + '</p>'
const html = css => `<!doctype html><style>body{margin:0}${css}</style><div class="box">${text}</div><div style="height:3000px">${text}</div>`
// Where every paragraph lies and how it wraps. Runs in the page, and in the viewer on the copy.
const layout = document => [...document.querySelectorAll('p')].map(p => p.getBoundingClientRect()).map(r => [r.left, r.width, r.height].map(Math.round).join()).join(' ')

test('the copy of a page has the room of the page\'s own scrollbar', async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'scrollbar-room-')), apps = await mkdtemp(path.join(tmpdir(), 'scrollbar-room-apps-'))
  const server = createServer((request, response) => { response.setHeader('Content-Type', 'text/html'); response.end(html(pages[request.url.slice(1)] ?? '')) })
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
  const host = new KernelBrowserHost(root, { appStorageRoot: apps })
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE, headless: true })
  t.after(async () => { await browser.close(); await host.stop(); server.close(); await rm(root, { recursive: true, force: true }); await rm(apps, { recursive: true, force: true }) })
  const viewer = await browser.newPage({ viewport: { width: 1600, height: 1000 } })

  for (const name of Object.keys(pages)) await t.test(name, async () => {
    const opened = await host.request({ op: 'open', url: `http://127.0.0.1:${server.address().port}/${name}` })
    const inPage = async expression => {
      const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(opened.tab_id).target_id)
      return (await connection.send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true }, sessionId)).result.value
    }
    while (await inPage(`location.pathname + document.readyState`) !== `/${name}complete`) await new Promise(resolve => setTimeout(resolve, 20))
    await host.request({ op: 'state' })
    const { subscription_id } = await host.request({ op: 'mirror_subscribe', tab_id: opened.tab_id, generation: opened.generation, device_scale_factor: 1, wire: 2 })
    await viewer.goto('about:blank'); await viewer.setContent('<div id="viewer"></div>'); await viewer.addScriptTag({ content: bundle.outputFiles[0].text })
    await viewer.evaluate(async () => { window.r = new Mirror.BrowserMirror2Renderer(document.getElementById('viewer'), async () => ({ accepted: true })); await window.r.ready() })
    let sequence = 0, stream = Buffer.alloc(0), base
    const next = async () => {
      let packet = await host.request({ op: 'mirror_next', subscription_id, generation: opened.generation, after_sequence: sequence, drift_nodes: [], wait_ms: 400 })
      if (packet.sequence === sequence) return
      sequence = packet.sequence
      if (packet.reset) stream = Buffer.alloc(0)
      if (packet.encoding === 'deflate') {
        stream = Buffer.concat([stream, Buffer.from(packet.packet_base64, 'base64')])
        const bytes = inflateRawSync(stream, { finishFlush: constants.Z_SYNC_FLUSH })
        packet = { ...JSON.parse(bytes.subarray(bytes.length - packet.packet_bytes)), resources: packet.resources ?? [], tiles: packet.tiles ?? [] }
      }
      if (!packet.reset && !packet.subscription_id) packet = { ...base, reset: false, nodes: undefined, ops: [], resources: [], tiles: [], ...packet, base_sequence: packet.sequence - 1, wire: 2 }
      base = packet
      // The window that shows the copy has the page's size, as the web client sets it.
      if (packet.css_width) await viewer.evaluate(([width, height]) => { const { style } = document.getElementById('viewer'); style.setProperty('--mirror-frame-width', `${width}px`); style.setProperty('--mirror-frame-height', `${height}px`) }, [packet.css_width, packet.css_height])
      await viewer.evaluate(packet => window.r.apply(Mirror.decodeMirror2Packet(packet)), packet)
    }
    const settle = async () => { for (let i = 0; i < 4; i++) await next() }
    const same = async () => {
      await settle()
      assert.equal(await viewer.evaluate(`(${layout})(window.r.frame.contentDocument)`), await inPage(`(${layout})(document)`))
    }
    await same()
    // A rule that comes or goes later: the copy follows without a new page.
    await inPage(`document.head.insertAdjacentHTML('beforeend', '<style id="late">html{scrollbar-gutter:stable!important;scrollbar-width:auto!important}</style>')`)
    await same()
    await inPage(`document.getElementById('late').remove()`)
    await same()
    await host.request({ op: 'close', tab_id: opened.tab_id, generation: opened.generation }).catch(() => {})
  })
})

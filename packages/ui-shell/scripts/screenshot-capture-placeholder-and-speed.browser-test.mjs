// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Region capture: show a placeholder frame in the prompt bar within 100 ms of releasing a drag
// without resizing the tile or prompt bar when the PNG arrives, and verify real DOM + surface capture.
import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const pw = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const chromium = pw.chromium ?? pw.default?.chromium
const src = relative => fileURLToPath(new URL(relative, import.meta.url))

const bundle = await build({
  stdin: {
    contents: `
      import React, { useState } from 'react'
      import { createRoot } from 'react-dom/client'
      import { flushSync } from 'react-dom'
      import { PromptAttachmentTiles } from ${JSON.stringify(src('../src/terminal-os/prompt-attachment-tiles.tsx'))}
      import { mountScreenshotCapture, startScreenshotCapture } from ${JSON.stringify(src('../src/screenshot/overlay.ts'))}
      import { captureTerminalRegion } from ${JSON.stringify(src('../src/screenshot/capture.ts'))}
      import { registerScreenshotSurface } from ${JSON.stringify(src('../src/screenshot/registry.ts'))}
      import { terminalOsStyles } from ${JSON.stringify(src('../src/terminal-os/styles.ts'))}
      import { promptBarStyles } from ${JSON.stringify(src('../src/terminal-os/prompt-bar-styles.ts'))}
      import { phonePromptStyles } from ${JSON.stringify(src('../src/terminal-os/phone-prompt-styles.ts'))}
      window.Row1739 = {
        React, useState, createRoot, flushSync,
        PromptAttachmentTiles, mountScreenshotCapture, startScreenshotCapture,
        captureTerminalRegion, registerScreenshotSurface,
        styles: [terminalOsStyles, promptBarStyles, phonePromptStyles].join('\\n'),
      }
    `,
    resolveDir: src('..'),
    loader: 'tsx',
  },
  bundle: true,
  format: 'iife',
  define: { 'import.meta.url': '"https://viewer.invalid/bundle.js"' },
  write: false,
})

test('region capture shows an immediate capturing frame (<100 ms) with zero tile resize at 1440px and 390px and captures DOM + complete surface PNGs', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const evidenceDir = process.env.ROW1739_EVIDENCE_DIR
  if (evidenceDir) fs.mkdirSync(evidenceDir, { recursive: true })

  for (const [label, viewport] of [
    ['desktop-1440', { width: 1440, height: 900 }],
    ['phone-390', { width: 390, height: 844 }],
  ]) {
    const page = await browser.newPage({ viewport, deviceScaleFactor: 1 })
    await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
      ? route.fulfill({
          contentType: 'text/html',
          body: `<!doctype html><html><head><style>
            html, body { margin: 0; height: 100%; background: #f6f6f4; font-family: system-ui, sans-serif; }
            .workspace-demo { padding: 24px; height: 420px; display: grid; gap: 12px; align-content: start; }
            .workspace-card { padding: 16px; border: 1px solid #d4d4d0; border-radius: 10px; background: #ffffff; }
            .prompt-host { position: fixed; left: 0; right: 0; bottom: 0; }
            .screenshot-capture-overlay { position: fixed; inset: 0; width: 100vw; height: 100vh; margin: 0; padding: 0; border: 0; z-index: 9999; cursor: crosshair; background: rgba(0,0,0,0.08); }
            .screenshot-capture-selection { position: fixed; border: 1px solid #2563eb; background: rgba(37,99,235,0.12); }
          </style></head><body class="terminal-os"><div class="workspace-demo"><div class="workspace-card"><h2>Room workspace</h2><p>Select a region to attach to the prompt bar.</p></div></div><div class="prompt-host" id="root"></div></body></html>`,
        })
      : route.abort())
    await page.goto('https://viewer.invalid/')
    await page.addScriptTag({ content: bundle.outputFiles[0].text })

    await page.evaluate(() => {
      const { React, useState, createRoot, flushSync, PromptAttachmentTiles, mountScreenshotCapture, styles } = window.Row1739
      const style = document.createElement('style')
      // Strip external @font-face declarations because the offline test page aborts network fetches.
      style.textContent = styles.replace(/@font-face\s*\{[^}]*\}/g, '')
      document.head.append(style)

      const fileToBase64 = file => new Promise((resolve, reject) => {
        const reader = new FileReader()
        reader.onload = () => resolve(String(reader.result).split(',')[1] ?? '')
        reader.onerror = () => reject(reader.error)
        reader.readAsDataURL(file)
      })

      let setPendingRef = null
      let setAttachmentsRef = null
      let seq = 0

      function DemoPrompt() {
        const [attachments, setAttachments] = useState([])
        const [pending, setPending] = useState([])
        setPendingRef = setPending
        setAttachmentsRef = setAttachments
        return React.createElement(
          'div',
          { className: 'prompt-bar', 'data-prompt-bar': '', 'data-phone-expanded': 'true' },
          React.createElement(
            'div',
            { className: 'prompt-box' },
            (attachments.length > 0 || pending.length > 0)
              ? React.createElement(PromptAttachmentTiles, {
                  attachments,
                  pendingCaptures: pending,
                  onRemove: idx => setAttachments(prev => prev.filter((_, i) => i !== idx)),
                  onCancelPending: id => {
                    const target = window.__pendingAborts?.get(id)
                    window.__pendingAborts?.delete(id)
                    setPending(prev => prev.filter(item => item.id !== id))
                    target?.()
                  },
                })
              : null,
            React.createElement('textarea', { className: 'prompt-composer', rows: 1, placeholder: 'Ask anything…' }),
          ),
        )
      }

      window.__pendingAborts = new Map()
      window.__events = []
      window.__releaseFinish = () => {}
      const finishGate = new Promise(resolve => { window.__releaseFinish = resolve })
      const root = createRoot(document.getElementById('root'))
      flushSync(() => root.render(React.createElement(DemoPrompt)))

      window.__unmount = mountScreenshotCapture({
        client: () => null,
        attachmentId: () => null,
        binding: () => 'room-1',
        begin: (region, abort) => {
          const id = `cap-${++seq}`
          window.__pendingAborts.set(id, abort)
          window.__events.push({ kind: 'begin', at: performance.now(), region })
          const remove = () => {
            window.__pendingAborts.delete(id)
            setPendingRef(prev => prev.filter(item => item.id !== id))
          }
          flushSync(() => setPendingRef(prev => [...prev, { id, width: region.width, height: region.height }]))
          return {
            finish: async (file, sourceUrl, check) => {
              await finishGate
              check()
              const contents_base64 = await fileToBase64(file)
              window.__events.push({ kind: 'finish', at: performance.now(), bytes: file.size })
              flushSync(() => {
                setAttachmentsRef(prev => [...prev, { url: sourceUrl, mime: file.type, filename: file.name, contents_base64 }])
                remove()
              })
              return true
            },
            cancel: remove,
          }
        },
        attach: async () => true,
        report: message => window.__events.push({ kind: 'report', message }),
      })
    })

    // Trigger region capture with Ctrl+Shift+S, drag a 240x120 region, release, and measure reaction time + geometry.
    await page.keyboard.press('Control+Shift+S')
    await page.waitForSelector('.screenshot-capture-overlay', { timeout: 2000 })

    // Install a MutationObserver to record the exact ms the capturing tile enters the DOM after pointerup.
    await page.evaluate(() => {
      window.__pointerUpAt = 0
      window.__capturingSeenAt = 0
      window.addEventListener('pointerup', () => { window.__pointerUpAt = performance.now() }, true)
      const mo = new MutationObserver(() => {
        if (!window.__capturingSeenAt && document.querySelector('[data-attachment-tile][data-kind="capturing"]')) {
          window.__capturingSeenAt = performance.now()
          const tile = document.querySelector('[data-attachment-tile][data-kind="capturing"]').getBoundingClientRect()
          const box = document.querySelector('.prompt-box').getBoundingClientRect()
          const frame = document.querySelector('.prompt-file-capturing-frame')
          window.__capturingRect = { tile: { w: tile.width, h: tile.height }, box: { w: box.width, h: box.height }, aspectRatio: frame?.style.aspectRatio ?? '' }
        }
      })
      mo.observe(document.getElementById('root'), { childList: true, subtree: true })
    })

    const dragEndX = viewport.width >= 600 ? 280 : 260
    await page.mouse.move(40, 40)
    await page.mouse.down()
    await page.mouse.move(dragEndX, 160)
    await page.mouse.up()

    // Wait for capturing tile (must appear immediately, < 100 ms!).
    try {
      await page.waitForSelector('[data-attachment-tile][data-kind="capturing"]', { timeout: 1000 })
    } catch (error) {
      const diag = await page.evaluate(() => ({
        events: window.__events,
        capturingSeenAt: window.__capturingSeenAt,
        pointerUpAt: window.__pointerUpAt,
        tiles: [...document.querySelectorAll('[data-attachment-tile]')].map(el => el.getAttribute('data-kind')),
        notices: [...document.querySelectorAll('[role="alert"], [role="status"]')].map(el => el.textContent),
      }))
      throw new Error(`${label}: capturing tile not visible (${JSON.stringify(diag)}): ${error instanceof Error ? error.message : String(error)}`)
    }
    if (evidenceDir) {
      await page.screenshot({ path: path.join(evidenceDir, `after-capturing-${label}.png`) })
    }

    // Release finish so the real captured PNG replaces the capturing tile atomically.
    await page.evaluate(() => window.__releaseFinish())
    await page.waitForSelector('[data-attachment-tile][data-kind="image"]', { timeout: 10000 })
    if (evidenceDir) {
      await page.screenshot({ path: path.join(evidenceDir, `after-attached-${label}.png`) })
    }

    const metrics = await page.evaluate(() => {
      const tile = document.querySelector('[data-attachment-tile][data-kind="image"]').getBoundingClientRect()
      const box = document.querySelector('.prompt-box').getBoundingClientRect()
      const capturingLeft = document.querySelectorAll('[data-attachment-tile][data-kind="capturing"]').length
      return {
        reactionMs: window.__capturingSeenAt - window.__pointerUpAt,
        capturingRect: window.__capturingRect,
        imageRect: { tile: { w: tile.width, h: tile.height }, box: { w: box.width, h: box.height } },
        capturingLeft,
        events: window.__events,
      }
    })

    assert.ok(metrics.reactionMs >= 0 && metrics.reactionMs < 100, `${label}: placeholder must appear within 100 ms (got ${metrics.reactionMs.toFixed(1)} ms)`)
    assert.equal(metrics.capturingLeft, 0, `${label}: capturing tile must be removed once attached`)
    assert.equal(metrics.imageRect.tile.w, metrics.capturingRect.tile.w, `${label}: tile width must not resize when image arrives`)
    assert.equal(metrics.imageRect.tile.h, metrics.capturingRect.tile.h, `${label}: tile height must not resize when image arrives`)
    assert.equal(metrics.imageRect.box.h, metrics.capturingRect.box.h, `${label}: prompt box height must not resize when image arrives`)
    assert.match(metrics.capturingRect.aspectRatio, /\d+\s*\/\s*\d+/, `${label}: capturing frame carries dragged aspect ratio`)

    await page.close()
  }
})

test('complete surface capture draws ImageBitmap directly without redundant image decode and produces valid PNG', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><html><body style="margin:0"><div id="surface" style="position:fixed;left:0;top:0;width:400px;height:300px;background:#112233"></div></body></html>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const { captureTerminalRegion, registerScreenshotSurface } = window.Row1739
    const el = document.getElementById('surface')
    // Build a real 400x300 PNG blob once.
    const c = document.createElement('canvas')
    c.width = 400; c.height = 300
    const ctx = c.getContext('2d')
    ctx.fillStyle = '#3366cc'; ctx.fillRect(0, 0, 400, 300)
    const blob = await new Promise(resolve => c.toBlob(resolve, 'image/png'))
    const buf = new Uint8Array(await blob.arrayBuffer())
    let bin = ''
    for (let i = 0; i < buf.length; i++) bin += String.fromCharCode(buf[i])
    const data_base64 = btoa(bin)
    const digestBuf = await crypto.subtle.digest('SHA-256', buf)
    const sha256 = Array.from(new Uint8Array(digestBuf)).map(b => b.toString(16).padStart(2, '0')).join('')

    let imageDecodes = 0
    const OrigImage = window.Image
    window.Image = class extends OrigImage {
      decode() { imageDecodes++; return super.decode() }
    }

    const fakeClient = {
      localDaemonProtocolVersion: 1058,
      send: async req => ({
        VisibleRegionCaptured: {
          capture: {
            capture_id: req.CaptureVisibleRegion.capture_id,
            surface: req.CaptureVisibleRegion.surface,
            sha256,
            data_base64,
            media_type: 'image/png',
            captured_at_ms: Date.now(),
            width: 400,
            height: 300,
          },
        },
      }),
    }
    const unregister = registerScreenshotSurface(el, () => ({
      bounds: { x: 0, y: 0, width: 400, height: 300 },
      frameWidth: 400,
      frameHeight: 300,
      client: fakeClient,
      source: { kind: 'browser_tab', tab_id: 'tab-1' },
    }))
    try {
      const t0 = performance.now()
      const res = await captureTerminalRegion({ x: 0, y: 0, width: 400, height: 300 }, { client: fakeClient, attachmentId: null, check: () => {} })
      const elapsedMs = performance.now() - t0
      return { bytes: res.file.size, type: res.file.type, imageDecodes, elapsedMs }
    } finally {
      unregister()
      window.Image = OrigImage
    }
  })

  assert.equal(out.type, 'image/png')
  assert.ok(out.bytes > 100, 'complete surface capture produces a non-empty PNG')
  assert.equal(out.imageDecodes, 0, 'complete surface capture must draw ImageBitmap directly without a second HTMLImageElement.decode()')
})

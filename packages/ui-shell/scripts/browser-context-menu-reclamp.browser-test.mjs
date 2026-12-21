// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: BrowserContextMenu re-clamps its fixed position inside the viewport
// whenever its rendered item set changes (same clientX/clientY with expanded request or actions).
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const nodePaths = [process.env.UI_SHELL_NODE_MODULES ?? src('../../../node_modules')]
const bundle = await build({
  stdin: {
    contents: `
      import React from 'react'
      import { createRoot } from 'react-dom/client'
      import { BrowserContextMenu } from './BrowserContextMenu.tsx'
      window.__mountMenu = (container, props) => {
        const root = createRoot(container)
        const render = nextProps => root.render(React.createElement(BrowserContextMenu, nextProps))
        render(props)
        return { render, unmount: () => root.unmount() }
      }
    `,
    resolveDir: src('../src/kernel-browser'),
    loader: 'ts',
  },
  nodePaths,
  bundle: true,
  format: 'iife',
  write: false,
})

test('MP-08/MP-10 Row 1449: BrowserContextMenu re-clamps inside viewport when items expand at same coordinates', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 640, height: 360 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({
      contentType: 'text/html',
      body: '<!doctype html><style>*{margin:0;box-sizing:border-box}.ds-menu{display:flex;flex-direction:column;background:#fff;border:1px solid #ccc}.ds-menu-item{height:36px;padding:0 12px;text-align:left;white-space:nowrap}</style><div class="shell"><div id="host"></div></div>',
    })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const result = await page.evaluate(async () => {
    const noop = () => {}
    const baseProps = {
      readOnly: false,
      onCut: noop,
      onPaste: noop,
      onSelectAll: noop,
      onClose: noop,
    }
    const handle = window.__mountMenu(document.getElementById('host'), {
      ...baseProps,
      request: { clientX: 520, clientY: 300, editable: false, selectionText: '', canSelectAll: true },
    })
    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))
    const rect1 = document.querySelector('[role="menu"]').getBoundingClientRect()

    // Same clientX/clientY, but now with link + editable selection + nav actions (tall 8-item menu).
    handle.render({
      ...baseProps,
      request: {
        clientX: 520,
        clientY: 300,
        linkUrl: 'https://example.invalid/very-long-article',
        editable: true,
        selectionText: 'selected text',
        canSelectAll: true,
      },
      actions: {
        openTab: noop,
        back: noop,
        forward: noop,
        reload: noop,
        canGoBack: true,
        canGoForward: true,
      },
    })
    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))
    const rect2 = document.querySelector('[role="menu"]').getBoundingClientRect()
    handle.unmount()
    return {
      vw: window.innerWidth,
      vh: window.innerHeight,
      rect1: { left: rect1.left, top: rect1.top, right: rect1.right, bottom: rect1.bottom, height: rect1.height },
      rect2: { left: rect2.left, top: rect2.top, right: rect2.right, bottom: rect2.bottom, height: rect2.height },
    }
  })

  assert.ok(result.rect2.height > result.rect1.height + 100, 'expanded menu should be significantly taller')
  assert.ok(result.rect2.bottom <= result.vh - 8 + 0.5, `expanded menu must re-clamp inside viewport height (${result.rect2.bottom} <= ${result.vh - 8})`)
  assert.ok(result.rect2.right <= result.vw - 8 + 0.5, `expanded menu must re-clamp inside viewport width (${result.rect2.right} <= ${result.vw - 8})`)
  assert.ok(result.rect2.top >= 8 - 0.5 && result.rect2.left >= 8 - 0.5, 'expanded menu must respect top/left edge margin')
})

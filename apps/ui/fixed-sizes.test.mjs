// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What arrives or is filtered inside a window never changes the size of the window's own parts: measured in the browser's layout.
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"
import { terminalOsStyles } from "@chariox/ui-shell/terminal-os/styles"
import { filesStyles } from "@chariox/ui-shell/terminal-os/programs/files/files-styles"
import { fileViewerStyles } from "@chariox/ui-shell/terminal-os/programs/files/file-viewer-styles"
import { phoneServiceStyles } from "@chariox/ui-shell/terminal-os/phone-service-styles"
import { workflowStyles } from "@chariox/ui-shell/terminal-os/workflows/workflow-styles"
import { contactsProgramStyles } from "@chariox/ui-shell/terminal-os/programs/contacts/contacts-styles"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))

async function openPage(t) {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return null }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 1000, height: 800 } })
  return {
    page,
    /** The height of each match of `selector` in the shell. */
    heights: async (html, selector) => {
      await page.setContent(`<!doctype html><style>${terminalOsStyles}${filesStyles}</style><div class="terminal-os">${html}</div>`)
      return page.locator(selector).evaluateAll(nodes => nodes.map(node => Math.round(node.getBoundingClientRect().height)))
    },
  }
}

test("the Apps sheet keeps its height whatever the search finds", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const tile = '<div class="desktop-tile desktop-app-tile"><span class="desktop-icon-bubble"></span><span class="desktop-tile-caption"><strong>App</strong></span></div>'
  const sheet = count => `<div class="shell-overlay apps-launcher"><div class="shortcut-sheet apps-launcher-sheet" role="dialog"><label class="command-search"><input type="search"></label><div class="desktop-icon-grid apps-launcher-grid">${tile.repeat(count)}</div></div></div>`
  const heights = []
  for (const count of [0, 1, 10, 80]) heights.push(...await opened.heights(sheet(count), ".apps-launcher-sheet"))
  assert.equal(new Set(heights).size, 1, `heights with 0, 1, 10 and 80 apps: ${heights}`)
  assert.ok(heights[0] > 300 && heights[0] < 800)
})

test("Files keeps the path's row while the folder is still being asked for", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const bundle = await build({ stdin: { contents: `
    import { createElement } from "react"
    import { renderToStaticMarkup } from "react-dom/server.browser"
    import { FilesPathBar, FilesPathPlace } from "./files-path-bar.js"
    const nothing = () => {}
    export const waiting = renderToStaticMarkup(createElement(FilesPathPlace))
    export const known = renderToStaticMarkup(createElement(FilesPathBar, { folder: "/home/project", go: nothing, drag: { over: null, target: () => ({}) }, typing: false, setTyping: nothing, goTo: nothing, refocus: nothing }))
  `, resolveDir: join(import.meta.dirname, "../../packages/ui-shell/dist/terminal-os/programs/files") }, bundle: true, write: false, format: "iife", globalName: "bar", platform: "browser", define: { "process.env.NODE_ENV": '"production"' } })
  await opened.page.addScriptTag({ content: bundle.outputFiles[0].text })
  const { waiting, known } = await opened.page.evaluate(() => ({ waiting: globalThis.bar.waiting, known: globalThis.bar.known }))
  const [before, after] = await opened.heights(waiting + known, ".files-path")
  assert.ok(before > 20)
  assert.equal(before, after)
})

test("phone controls in Settings, Files viewer, Workflows picker, and Contacts menu meet 44px touch targets", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  await opened.page.setViewportSize({ width: 390, height: 844 })
  await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}${phoneServiceStyles}${fileViewerStyles}${workflowStyles}${contactsProgramStyles}</style>
    <div class="terminal-os"><div class="shell">
      <div class="settings-shell">
        <div class="software-update-actions">
          <button type="button" class="window-action" data-test="update-menu" aria-label="More actions for Claude">⋮</button>
        </div>
      </div>
      <div data-files-viewer="true">
        <div class="files-viewer-tabs" role="tablist">
          <button type="button" role="tab" class="window-tab active" data-test="files-rendered">Rendered</button>
          <button type="button" role="tab" class="window-tab" data-test="files-source">Source</button>
        </div>
        <div class="files-vcard-bar">
          <span>Contact card</span>
          <button type="button" class="button-inverted" data-test="files-vcard">Import</button>
        </div>
        <div class="files-viewer-status">
          <button type="button" class="button-ghost button-compact" data-files-goto-line data-test="files-goto">Go to line 1</button>
          <button type="button" class="window-action" data-files-goto-end data-test="files-end" aria-label="Go to end">↓</button>
        </div>
      </div>
      <div class="new-workflow-surface" style="position:static">
        <button type="button" class="prompt-setting prompt-setting-machine" data-new-workflow-room data-test="wf-room">Room</button>
      </div>
      <div class="contacts-menu-popover" style="position:static">
        <button type="button" class="contacts-menu-item" data-test="contacts-import">Import…</button>
      </div>
    </div></div>`)
  const rects = await opened.page.evaluate(() => {
    const out = { overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth }
    for (const el of document.querySelectorAll("[data-test]")) {
      const r = el.getBoundingClientRect()
      out[el.getAttribute("data-test")] = { w: Math.round(r.width), h: Math.round(r.height) }
    }
    return out
  })
  assert.equal(rects.overflowX, 0, `no horizontal overflow: ${JSON.stringify(rects)}`)
  assert.ok(rects["update-menu"].w >= 44 && rects["update-menu"].h >= 44, `Settings update menu >=44x44: ${JSON.stringify(rects["update-menu"])}`)
  assert.ok(rects["files-rendered"].h >= 44, `Files Rendered tab >=44px tall: ${JSON.stringify(rects["files-rendered"])}`)
  assert.ok(rects["files-source"].h >= 44, `Files Source tab >=44px tall: ${JSON.stringify(rects["files-source"])}`)
  assert.ok(rects["files-vcard"].h >= 44, `Files vcard button >=44px tall: ${JSON.stringify(rects["files-vcard"])}`)
  assert.ok(rects["files-goto"].h >= 44, `Files goto-line >=44px tall: ${JSON.stringify(rects["files-goto"])}`)
  assert.ok(rects["files-end"].w >= 44 && rects["files-end"].h >= 44, `Files go-to-end action >=44x44: ${JSON.stringify(rects["files-end"])}`)
  assert.ok(rects["wf-room"].h >= 44, `Workflows Room picker >=44px tall: ${JSON.stringify(rects["wf-room"])}`)
  assert.ok(rects["contacts-import"].h >= 44, `Contacts menu item >=44px tall: ${JSON.stringify(rects["contacts-import"])}`)
})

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
import { overviewStyles } from "@chariox/ui-shell/terminal-os/overview-styles"
import { phoneTypeStyles } from "@chariox/ui-shell/terminal-os/phone-type-styles"
import { phoneWorkSheetStyles } from "@chariox/ui-shell/terminal-os/phone-work-sheet-styles"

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

test("Keyboard shortcuts key-binding pills stay single-line without clipping and meet 44px on phone", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  await opened.page.setViewportSize({ width: 390, height: 844 })
  await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}${overviewStyles}${phoneTypeStyles}${phoneWorkSheetStyles}</style>
    <div class="terminal-os"><div class="shell">
      <div class="shell-overlay" data-has-phone-sheet="true">
        <div class="shortcut-sheet" data-phone-sheet="true" role="dialog" aria-label="Keyboard shortcuts">
          <div class="shortcut-list">
            <div class="shortcut-row">
              <span>Open or collapse the carried agent</span>
              <button type="button" class="key-binding">Alt + Shift + C</button>
            </div>
            <div class="shortcut-row">
              <span>Show or hide window, pane and view headers</span>
              <button type="button" class="key-binding">Alt + Shift + E</button>
            </div>
            <div class="shortcut-row">
              <span>Previous Desk</span>
              <button type="button" class="key-binding">Alt + Shift + Page Up</button>
            </div>
          </div>
        </div>
      </div>
    </div></div>`)
  const rows = await opened.page.evaluate(() => {
    return {
      overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
      items: [...document.querySelectorAll(".shortcut-row")].map(row => {
        const btn = row.querySelector(".key-binding")
        const range = document.createRange()
        range.selectNodeContents(btn.firstChild)
        const lineCount = range.getClientRects().length
        const rect = btn.getBoundingClientRect()
        return {
          text: btn.textContent,
          h: Math.round(rect.height),
          lineCount,
          clippedY: btn.scrollHeight > btn.clientHeight + 1,
          borderRadius: getComputedStyle(row).borderRadius,
        }
      }),
    }
  })
  assert.equal(rows.overflowX, 0, `no horizontal overflow: ${JSON.stringify(rows)}`)
  for (const item of rows.items) {
    assert.equal(item.lineCount, 1, `key-binding "${item.text}" must stay single-line, got ${item.lineCount} lines`)
    assert.equal(item.clippedY, false, `key-binding "${item.text}" must not clip vertically`)
    assert.ok(item.h >= 44, `key-binding "${item.text}" must be >=44px on phone, got ${item.h}px`)
    assert.equal(item.borderRadius, "0px", `phone shortcut-row divider stays flat, got ${item.borderRadius}`)
  }
})

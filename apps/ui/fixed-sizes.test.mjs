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
import { phoneServiceStyles } from "@chariox/ui-shell/terminal-os/phone-service-styles"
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

test("phone sheet CTAs, form inputs, search fields, and placeholder buttons meet 44px touch targets at 390px", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  await opened.page.setViewportSize({ width: 390, height: 844 })
  await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}${phoneServiceStyles}${phoneWorkSheetStyles}</style>
    <div class="terminal-os"><div class="shell">
      <div class="shell-overlay" data-has-phone-sheet="true">
        <div class="new-room-popup" data-phone-sheet="true">
          <p class="new-room-status"><span>No provider is signed in on this machine</span><button type="button" class="new-room-retry">Accounts</button></p>
          <button type="submit" class="create-room-button"><span>Create Room</span></button>
        </div>
      </div>
      <div class="shell-overlay" data-has-phone-sheet="true">
        <div class="app-popup" data-phone-sheet="true">
          <input class="ui-input" type="password" aria-label="Vault passphrase">
          <select class="ui-select" aria-label="Duration"><option>1 hour</option></select>
        </div>
      </div>
      <div class="shell-overlay apps-launcher" data-has-phone-sheet="true">
        <div class="shortcut-sheet apps-launcher-sheet" data-phone-sheet="true">
          <label class="command-search"><input type="search" aria-label="Search apps" placeholder="Search apps"></label>
        </div>
      </div>
      <div class="placeholder-view vault-placeholder">
        <button type="button" class="button-inverted vault-unlock-button">Create Vault</button>
      </div>
      <div class="kernel-browser-page-placeholder">
        <button type="button" class="button-secondary">Try again</button>
      </div>
    </div></div>`)
  const heights = await opened.page.evaluate(() => {
    const h = sel => Math.round(document.querySelector(sel).getBoundingClientRect().height)
    return {
      overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
      createRoom: h(".create-room-button"),
      newRoomRetry: h(".new-room-retry"),
      vaultInput: h(".app-popup .ui-input"),
      vaultSelect: h(".app-popup .ui-select"),
      commandSearchLabel: h(".command-search"),
      commandSearchInput: h(".command-search input"),
      vaultUnlock: h(".vault-unlock-button"),
      browserRetry: h(".kernel-browser-page-placeholder .button-secondary"),
    }
  })
  assert.equal(heights.overflowX, 0, `no horizontal overflow: ${JSON.stringify(heights)}`)
  for (const [name, px] of Object.entries(heights)) {
    if (name === "overflowX") continue
    assert.ok(px >= 44, `${name} must be >=44px on phone, got ${px}px (${JSON.stringify(heights)})`)
  }
})

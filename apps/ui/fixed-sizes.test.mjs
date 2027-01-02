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
import { vaultStyles } from "@chariox/ui-shell/terminal-os/programs/vault-styles"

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

test("Vault phone detail and New secret controls beat desktop utility specificity to reach 44px", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  await opened.page.setViewportSize({ width: 390, height: 844 })
  await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}${vaultStyles}</style>
    <div class="terminal-os"><div class="shell">
      <div class="vault-phone-detail" data-phone-sheet="true">
        <form class="vault-new-form">
          <label>Name<input class="ui-input" data-test="name"></label>
          <label>Kind<select class="ui-select" data-test="kind"><option>Password</option></select></label>
          <div class="vault-new-actions">
            <button type="button" class="button-secondary" data-vault-generate data-test="generate">Generate</button>
            <button type="submit" class="button-inverted" data-vault-create-save data-test="save">Save</button>
            <button type="button" class="button-secondary" data-test="cancel">Cancel</button>
          </div>
        </form>
        <div class="vault-entry-detail">
          <div class="vault-secret-line">
            <button type="button" class="button-inverted" data-vault-copy data-test="copy">Copy</button>
            <button type="button" class="button-secondary" data-vault-replace data-test="replace">Replace</button>
          </div>
        </div>
      </div>
    </div></div>`)
  const heights = await opened.page.evaluate(() => {
    const out = { overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth }
    for (const el of document.querySelectorAll("[data-test]")) {
      out[el.getAttribute("data-test")] = Math.round(el.getBoundingClientRect().height)
    }
    return out
  })
  assert.equal(heights.overflowX, 0)
  for (const [k, h] of Object.entries(heights)) {
    if (k === "overflowX") continue
    assert.ok(h >= 44, `Vault phone ${k} must be >=44px, got ${h}px (${JSON.stringify(heights)})`)
  }
})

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

test("Desks overview Empty desk pill has readable wash and phone delete controls meet 44px", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  await opened.page.setViewportSize({ width: 390, height: 844 })
  const bundle = await build({
    stdin: {
      contents: `
        import { createElement } from "react"
        import { createRoot } from "react-dom/client"
        import { DeskOverview } from "./desk-overview.js"
        export function mount(target) {
          const state = {
            activeDeskId: "d1",
            desks: [
              { id: "d1", name: "Desk 1", windows: [], focusedWindowId: null },
              { id: "d2", name: "Desk 2", windows: [], focusedWindowId: null },
            ],
          }
          const noop = () => {}
          createRoot(target).render(createElement(DeskOverview, { state, onSwitch: noop, onAdd: noop, onRemove: noop, onClose: noop }))
        }
      `,
      resolveDir: join(import.meta.dirname, "../../packages/ui-shell/dist/terminal-os"),
    },
    bundle: true,
    write: false,
    format: "iife",
    globalName: "deskTest",
    platform: "browser",
    define: { "process.env.NODE_ENV": '"production"' },
  })
  await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}${overviewStyles}</style><div class="terminal-os"><div class="shell"><div id="host"></div></div></div>`)
  await opened.page.addScriptTag({ content: bundle.outputFiles[0].text })
  await opened.page.evaluate(() => globalThis.deskTest.mount(document.getElementById("host")))
  await opened.page.locator('[data-desk-id="d2"] [data-action="overview-remove-desk"]').click()
  await opened.page.locator('[data-desk-id="d2"] .desk-delete-confirmation:not([hidden])').waitFor({ state: "visible" })
  const m = await opened.page.evaluate(() => {
    const card = document.querySelector('[data-desk-id="d2"]')
    const empty = card.querySelector(".desk-preview-empty")
    const emptyCs = getComputedStyle(empty)
    const del = card.querySelector(".desk-delete-button").getBoundingClientRect()
    const actions = [...card.querySelectorAll(".desk-delete-confirmation .dialog-actions button")].map(b => ({
      text: b.textContent.trim(),
      h: Math.round(b.getBoundingClientRect().height),
    }))
    return {
      overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
      emptyBg: emptyCs.backgroundColor,
      emptyPadL: parseFloat(emptyCs.paddingLeft),
      delW: Math.round(del.width),
      delH: Math.round(del.height),
      actions,
    }
  })
  assert.equal(m.overflowX, 0)
  assert.notEqual(m.emptyBg, "rgba(0, 0, 0, 0)", `Empty desk pill needs visible backdrop wash: ${JSON.stringify(m)}`)
  assert.ok(m.emptyPadL >= 8, `Empty desk pill needs horizontal padding: ${m.emptyPadL}`)
  assert.ok(m.delW >= 44 && m.delH >= 44, `Desk delete button >=44x44: ${m.delW}x${m.delH}`)
  assert.equal(m.actions.length, 2, `Cancel and Delete buttons render: ${JSON.stringify(m.actions)}`)
  for (const a of m.actions) assert.ok(a.h >= 44, `Desk delete confirmation ${a.text} >=44px: ${a.h}px`)
})

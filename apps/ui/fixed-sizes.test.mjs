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
import { sourcesStyles } from "@chariox/ui-shell/terminal-os/notification-center/sources-styles"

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

test("Create Source centers Runs on dot with machine name and meets 44px phone touch targets", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  await opened.page.setViewportSize({ width: 390, height: 844 })
  await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}${sourcesStyles}</style>
    <div class="terminal-os"><div class="shell"><div class="center-create" data-source-create="true">
      <h2>What do you want to watch?</h2>
      <div class="prompt-box center-prompt">
        <textarea class="prompt-composer" rows="2"></textarea>
        <span class="prompt-toolbar"><button type="button" class="send-button" data-action="create-send" aria-label="Start">→</button></span>
      </div>
      <span class="center-runs-on"><span data-runs-label>Runs on</span> <button type="button" class="sidebar-kernel-chooser prompt-setting files-kernel-picker" data-files-kernel-picker="true"><span class="kernel-status-dot reachable"></span><span data-picker-name>studio-box</span></button></span>
      <button type="button" class="button-secondary" data-action="create-cancel">Back to sources</button>
    </div></div></div>`)
  const m = await opened.page.evaluate(() => {
    const centerY = el => { const r = el.getBoundingClientRect(); return r.top + r.height / 2 }
    const send = document.querySelector(".center-prompt .send-button").getBoundingClientRect()
    const picker = document.querySelector(".center-runs-on .files-kernel-picker")
    const pickerRect = picker.getBoundingClientRect()
    const cancel = document.querySelector('[data-action="create-cancel"]').getBoundingClientRect()
    return {
      overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
      dotOffset: Math.abs(centerY(picker.querySelector(".kernel-status-dot")) - centerY(picker.querySelector("[data-picker-name]"))),
      labelOffset: Math.abs(centerY(document.querySelector("[data-runs-label]")) - centerY(picker)),
      sendW: Math.round(send.width),
      sendH: Math.round(send.height),
      pickerH: Math.round(pickerRect.height),
      cancelH: Math.round(cancel.height),
    }
  })
  assert.equal(m.overflowX, 0, `no horizontal overflow: ${JSON.stringify(m)}`)
  assert.ok(m.dotOffset <= 1.5, `status dot vertically centered with machine name, offset=${m.dotOffset.toFixed(1)}px`)
  assert.ok(m.labelOffset <= 1.5, `'Runs on' vertically centered with picker, offset=${m.labelOffset.toFixed(1)}px`)
  assert.ok(m.sendW >= 44 && m.sendH >= 44, `Send button >=44x44: ${m.sendW}x${m.sendH}`)
  assert.ok(m.pickerH >= 44, `Runs on picker >=44px tall: ${m.pickerH}`)
  assert.ok(m.cancelH >= 44, `Back to sources >=44px tall: ${m.cancelH}`)
})

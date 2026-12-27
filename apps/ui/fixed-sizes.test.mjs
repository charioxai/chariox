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

test("Contacts empty state centers horizontally without index rail and hides Notes resize grip on phone", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  await opened.page.setViewportSize({ width: 390, height: 844 })
  await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}${contactsProgramStyles}</style>
    <div class="terminal-os"><div class="shell"><div class="contacts-root" data-mode="standalone">
      <div class="contacts-list-wrap" data-wrap="empty">
        <div class="contacts-scroll" data-contacts-scroll>
          <div class="contacts-empty-box"><p>No contacts yet.</p><button type="button" class="contacts-pill-btn">Import from iPhone or Android (.vcf)</button></div>
        </div>
      </div>
      <div class="contacts-list-wrap" data-wrap="populated" data-has-index-rail="true">
        <div class="contacts-scroll" data-contacts-scroll>
          <div class="contacts-empty-box"><p>Row</p></div>
        </div>
      </div>
      <textarea class="contacts-field-textarea" aria-label="Notes"></textarea>
    </div></div></div>`)
  const m = await opened.page.evaluate(() => {
    const cx = el => { const r = el.getBoundingClientRect(); return r.left + r.width / 2 }
    const emptyWrap = document.querySelector('[data-wrap="empty"]')
    const emptyBtn = emptyWrap.querySelector(".contacts-pill-btn")
    const emptyScroll = emptyWrap.querySelector("[data-contacts-scroll]")
    const popScroll = document.querySelector('[data-wrap="populated"] [data-contacts-scroll]')
    const notes = document.querySelector(".contacts-field-textarea")
    return {
      centerDiff: Math.abs(cx(emptyBtn) - cx(emptyWrap)),
      emptyPadLeft: parseFloat(getComputedStyle(emptyScroll).paddingLeft),
      emptyPadRight: parseFloat(getComputedStyle(emptyScroll).paddingRight),
      popPadRight: parseFloat(getComputedStyle(popScroll).paddingRight),
      notesResize: getComputedStyle(notes).resize,
    }
  })
  assert.ok(m.centerDiff <= 1, `empty state button centered horizontally, diff=${m.centerDiff.toFixed(1)}px (${JSON.stringify(m)})`)
  assert.equal(m.emptyPadLeft, m.emptyPadRight, `symmetric padding without index rail: ${JSON.stringify(m)}`)
  assert.ok(m.popPadRight >= 28, `populated list reserves 28px for index rail: ${m.popPadRight}`)
  assert.equal(m.notesResize, "none", `Notes textarea hides resize grip on phone: ${m.notesResize}`)
})

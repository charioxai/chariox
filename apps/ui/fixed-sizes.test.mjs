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
import { machinesStyles } from "@chariox/ui-shell/terminal-os/machines/machines-styles"
import { phoneServiceStyles } from "@chariox/ui-shell/terminal-os/phone-service-styles"
import { phoneTypeStyles } from "@chariox/ui-shell/terminal-os/phone-type-styles"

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

test("phone Machines rows display status, kind and chevron at 390px without overflow or dead menu gap", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  await opened.page.setViewportSize({ width: 390, height: 844 })
  await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}${machinesStyles}${phoneTypeStyles}${phoneServiceStyles}</style>
    <div class="terminal-os"><div class="shell"><div class="machines-view workflow-settings"><div class="inventory-table-scroll">
      <table class="inventory-table" data-inventory-table="true" data-has-actions="true"><tbody>
        <tr data-machine-id="m-own" data-machine-node="machine">
          <th scope="row"><button type="button" class="nav-row phone-machine-row" data-phone-machine-open="true">
            <span class="phone-machine-row-main">
              <span class="phone-machine-row-head">
                <span class="phone-machine-row-name">studio-box</span>
                <span class="phone-machine-row-state"><span class="machines-status"><span class="kernel-status-dot reachable" data-kernel-status="connected" role="img" aria-label="reachable"></span><span>Connected</span></span></span>
              </span>
              <small class="phone-machine-row-detail">Own</small>
            </span>
            <svg class="icon" viewBox="0 0 16 16" aria-hidden="true"><path d="M6 3l5 5-5 5"/></svg>
          </button></th>
          <td></td><td>0.0%</td><td>0.0 MiB</td><td>—</td><td>—</td>
          <td><span class="machines-menu-slot" aria-hidden="true"></span></td>
        </tr>
        <tr data-machine-id="m-remote" data-machine-node="machine">
          <th scope="row"><button type="button" class="nav-row phone-machine-row" data-phone-machine-open="true">
            <span class="phone-machine-row-main">
              <span class="phone-machine-row-head">
                <span class="phone-machine-row-name">workstation-long-name-west</span>
                <span class="phone-machine-row-state"><span class="machines-status"><span class="kernel-status-dot unreachable" data-kernel-status="offline" role="img" aria-label="offline"></span><span>Offline</span></span></span>
              </span>
              <small class="phone-machine-row-detail">Own · 2 instances</small>
            </span>
            <svg class="icon" viewBox="0 0 16 16" aria-hidden="true"><path d="M6 3l5 5-5 5"/></svg>
          </button></th>
          <td></td><td>—</td><td>—</td><td>—</td><td>—</td>
          <td><button type="button" class="window-action" data-row-actions="true" aria-label="Actions for workstation-long-name-west"><svg class="icon" viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="1"/></svg></button></td>
        </tr>
      </tbody></table>
    </div></div></div></div>`)
  const metrics = await opened.page.evaluate(() => {
    const ownTr = document.querySelector('tr[data-machine-id="m-own"]')
    const ownBtn = ownTr.querySelector("[data-phone-machine-open]")
    const ownDot = ownBtn.querySelector(".kernel-status-dot")
    const ownChevron = ownBtn.querySelector(":scope > .icon")
    const ownSlotTd = ownTr.querySelector("td:last-child")
    const remoteTr = document.querySelector('tr[data-machine-id="m-remote"]')
    const remoteBtn = remoteTr.querySelector("[data-phone-machine-open]")
    const remoteMenu = remoteTr.querySelector("[data-row-actions]")
    return {
      overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
      ownBtnH: ownBtn.getBoundingClientRect().height,
      ownBtnRight: ownBtn.getBoundingClientRect().right,
      ownTrRight: ownTr.getBoundingClientRect().right,
      ownDotW: ownDot.getBoundingClientRect().width,
      ownDotH: ownDot.getBoundingClientRect().height,
      ownChevronW: ownChevron.getBoundingClientRect().width,
      ownSlotTdW: ownSlotTd.getBoundingClientRect().width,
      remoteBtnRight: remoteBtn.getBoundingClientRect().right,
      remoteMenuLeft: remoteMenu.getBoundingClientRect().left,
      remoteMenuW: remoteMenu.getBoundingClientRect().width,
      remoteMenuH: remoteMenu.getBoundingClientRect().height,
    }
  })
  assert.equal(metrics.overflowX, 0, `no horizontal overflow at 390px: ${JSON.stringify(metrics)}`)
  assert.ok(metrics.ownBtnH >= 44, `phone machine row >=44px tall: ${metrics.ownBtnH}`)
  assert.ok(metrics.ownDotW >= 6 && metrics.ownDotH >= 6, `status dot visible: ${metrics.ownDotW}x${metrics.ownDotH}`)
  assert.ok(metrics.ownChevronW >= 12, `chevron visible: ${metrics.ownChevronW}`)
  assert.equal(Math.round(metrics.ownSlotTdW), 0, `empty menu slot collapses on phone: ${metrics.ownSlotTdW}`)
  assert.ok(Math.abs(metrics.ownTrRight - metrics.ownBtnRight) <= 1, `own row fills full width without dead menu gap: tr=${metrics.ownTrRight} btn=${metrics.ownBtnRight}`)
  assert.ok(metrics.remoteMenuW >= 44 && metrics.remoteMenuH >= 44, `row menu button >=44x44: ${metrics.remoteMenuW}x${metrics.remoteMenuH}`)
  assert.ok(metrics.remoteBtnRight <= metrics.remoteMenuLeft + 0.5, `row button and menu button never overlap: btnRight=${metrics.remoteBtnRight} menuLeft=${metrics.remoteMenuLeft}`)
})

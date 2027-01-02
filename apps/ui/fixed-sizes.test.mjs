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

test("row 2714: phone Files Sync, Transfers, and Trash Undo controls meet 44px touch targets while desktop stays compact", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const bundle = await build({
    stdin: {
      contents: `
        import { createElement } from "react"
        import { flushSync } from "react-dom"
        import { createRoot } from "react-dom/client"
        import { filesStyles, phoneFilesStyles } from "./files-styles.js"
        import { FilesSyncPanel } from "./files-sync.js"
        import { FilesTransferList } from "./files-transfers.js"
        const noop = async () => {}
        const activeSync = {
          syncId: "sync-1",
          name: "Notes",
          path: "/home/studio/Notes",
          state: "conflict",
          paused: false,
          conflicts: ["plan (conflict, workstation, 19-00).md"],
          peers: [{ machine: "workstation", path: "~/Notes", state: "synced", error: null }],
        }
        const otherSync = {
          syncId: "sync-2",
          name: "Docs",
          path: "/home/studio/Docs",
          state: "synced",
          paused: false,
          conflicts: [],
          peers: [{ machine: "workstation", path: "~/Docs", state: "synced", error: null }],
        }
        const transfers = [{
          id: "tx-1",
          kernelId: "k1",
          name: "archive.tar.gz",
          target: "workstation",
          state: "copying",
          done: 4096,
          total: 8192,
          files: { done: 2, total: 4 },
          error: null,
          startedMs: Date.now(),
        }]
        export const styles = filesStyles + "\\n" + phoneFilesStyles
        export function mount(host) {
          const shell = document.createElement("div")
          shell.className = "shell"
          const container = document.createElement("div")
          shell.append(container)
          host.append(shell)
          flushSync(() => {
            createRoot(container).render(createElement("div", { className: "files-window" },
              createElement(FilesSyncPanel, {
                folder: "/home/studio/Notes",
                activeSync,
                syncs: [activeSync, otherSync],
                peerMachines: ["workstation"],
                createSync: noop,
                setPaused: noop,
                removeSync: noop,
                openFolder: () => {},
                revealFile: () => {},
                keepConflict: noop,
                trashConflict: noop,
                close: () => {},
              }),
              createElement(FilesSyncPanel, {
                folder: "/home/studio/Projects",
                activeSync: null,
                syncs: [otherSync],
                peerMachines: ["workstation"],
                createSync: noop,
                setPaused: noop,
                removeSync: noop,
                openFolder: () => {},
                revealFile: () => {},
                keepConflict: noop,
                trashConflict: noop,
                close: () => {},
              }),
              createElement(FilesTransferList, { rows: transfers, cancel: () => {} }),
              createElement("p", { className: "files-notice files-trashed", role: "status", "data-files-trashed": "" },
                "Moved to Trash ",
                createElement("button", { type: "button", className: "button-ghost button-compact", "data-files-undo": "" }, "Undo"),
              ),
            ))
          })
        }
      `,
      resolveDir: join(import.meta.dirname, "../../packages/ui-shell/dist/terminal-os/programs/files"),
    },
    bundle: true,
    write: false,
    format: "iife",
    globalName: "filesPanelFixture",
    platform: "browser",
    define: { "process.env.NODE_ENV": '"production"', "import.meta.url": '"https://chariox.local/app.js"' },
  })

  await opened.page.setViewportSize({ width: 390, height: 844 })
  await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}</style><div class="terminal-os" id="host"></div>`)
  await opened.page.addScriptTag({ content: bundle.outputFiles[0].text })
  await opened.page.evaluate(() => {
    const s = document.createElement("style")
    s.textContent = globalThis.filesPanelFixture.styles
    document.head.append(s)
    globalThis.filesPanelFixture.mount(document.getElementById("host"))
  })

  const phone = await opened.page.evaluate(() => {
    const rect = sel => {
      const el = document.querySelector(sel)
      if (!el) return null
      const r = el.getBoundingClientRect()
      return { w: Math.round(r.width * 10) / 10, h: Math.round(r.height * 10) / 10 }
    }
    return {
      overflowX: document.documentElement.scrollWidth > window.innerWidth,
      conflictName: rect(".files-sync-conflict-name"),
      conflictOpen: rect("[data-files-sync-conflict-open]"),
      conflictKeep: rect("[data-files-sync-conflict-keep]"),
      conflictTrash: rect("[data-files-sync-conflict-trash]"),
      syncPause: rect("[data-files-sync-pause]"),
      syncRemove: rect("[data-files-sync-remove]"),
      syncMachine: rect("[data-files-sync-machine]"),
      syncRemotePath: rect("[data-files-sync-remote-path]"),
      syncCreate: rect("[data-files-sync-create]"),
      syncCancel: rect("[data-files-sync-create-cancel]"),
      syncListItem: rect(".files-sync-list-item"),
      transferCancel: rect("[data-files-transfer-cancel]"),
      trashUndo: rect("[data-files-undo]"),
    }
  })
  assert.equal(phone.overflowX, false, "phone Files controls must not overflow horizontally")
  for (const [name, box] of Object.entries(phone)) {
    if (name === "overflowX") continue
    assert.ok(box, `expected rendered Files control ${name}`)
    assert.ok(box.h >= 44, `phone Files ${name} height ${box.h} < 44`)
    if (name === "trashUndo") {
      assert.ok(box.w >= 44, `phone Files ${name} width ${box.w} < 44`)
    }
  }

  await opened.page.setViewportSize({ width: 1440, height: 900 })
  const desktop = await opened.page.evaluate(() => ({
    conflictOpenH: Math.round(document.querySelector("[data-files-sync-conflict-open]").getBoundingClientRect().height),
    syncCreateH: Math.round(document.querySelector("[data-files-sync-create]").getBoundingClientRect().height),
    transferCancelH: Math.round(document.querySelector("[data-files-transfer-cancel]").getBoundingClientRect().height),
    trashUndoH: Math.round(document.querySelector("[data-files-undo]").getBoundingClientRect().height),
  }))
  assert.ok(desktop.conflictOpenH <= 32, `desktop conflict Open should stay compact, got ${desktop.conflictOpenH}`)
  assert.ok(desktop.syncCreateH <= 32, `desktop Sync folder should stay compact, got ${desktop.syncCreateH}`)
  assert.ok(desktop.transferCancelH <= 32, `desktop transfer Cancel should stay compact, got ${desktop.transferCancelH}`)
  assert.ok(desktop.trashUndoH <= 32, `desktop trash Undo should stay compact, got ${desktop.trashUndoH}`)
})

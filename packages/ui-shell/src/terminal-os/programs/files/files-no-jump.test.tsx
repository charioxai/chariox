// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { terminalOsStyles } from "../../styles.js"
import { FilesColumns } from "./files-columns.js"
import { filesStyles } from "./files-styles.js"
import { FilesToolbar } from "./files-toolbar.js"
import type { EntryContext } from "./files-entry.js"
import type { FolderRead } from "./use-folders.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

const emptyContext: EntryContext = {
  selected: new Set(),
  cut: new Set(),
  pick: () => {},
  open: () => {},
  menu: () => {},
  drag: { dragging: new Set(), over: null, hint: null, start: () => {}, end: () => {}, target: () => ({ onDragOver: () => {}, onDragLeave: () => {}, onDrop: () => {} }) },
}

const makeRead = (path: string, names: readonly string[]): FolderRead => ({
  listing: {
    path,
    entries: names.map(name => ({ name, path: `${path === "/" ? "" : path}/${name}`, kind: "directory" as const, size: 0, modifiedMs: 0, revision: "1", mode: 0o755 })),
  },
  refusal: null,
})

test("Place 6 Files toolbar buttons stay steady when transfers start and column 1 keeps steady width when opening column 2", async t => {
  const executablePath = chromiumPath()
  if (!executablePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
    return t.skip("Chromium unavailable")
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 1200, height: 800 }, reducedMotion: "reduce" })

  const host = document.createElement("div")
  host.className = "terminal-os"
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  const reads = new Map<string, FolderRead>([
    ["/home", makeRead("/home", ["alpha", "beta", "gamma"])],
    ["/home/alpha", makeRead("/home/alpha", ["one", "two"])],
  ])

  const renderFiles = (hasTransfers: boolean, chain: readonly string[]) => (
    <div className="files-window" style={{ width: 960, height: 600 }}>
      <FilesToolbar
        picker={<span className="files-kernel-picker"><span>local</span></span>}
        view="finder"
        mode="columns"
        setView={() => {}}
        setMode={() => {}}
        canCopy
        canPaste
        canDownload={false}
        copy={() => {}}
        cut={() => {}}
        paste={() => {}}
        download={() => {}}
        upload={() => {}}
        hasTransfers={hasTransfers}
        progress={null}
        transfersOpen={false}
        toggleTransfers={() => {}}
        pasteRef={() => {}}
      />
      <div className="files-body">
        <FilesColumns chain={chain} reads={reads} active={null} context={emptyContext} viewer={null} />
      </div>
    </div>
  )

  const paint = async () => {
    const styles = [...document.head.querySelectorAll("style")].map(n => n.outerHTML).join("")
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${filesStyles}</style>${styles}</head><body>${host.outerHTML}</body></html>`)
    await page.locator(".files-window").waitFor({ state: "visible", timeout: 5000 })
  }

  const measure = () => page.evaluate(() => {
    const buttons = [...document.querySelectorAll(".files-toolbar > .files-toolbar-action")].map(el => {
      const b = el.getBoundingClientRect()
      return { label: el.getAttribute("aria-label"), x: Math.round(b.x), w: Math.round(b.width) }
    })
    const col1 = document.querySelector('[data-files-column="/home"]')?.getBoundingClientRect()
    const row1 = document.querySelector('[data-files-column="/home"] .files-row')?.getBoundingClientRect()
    return {
      buttons,
      col1W: col1 ? Math.round(col1.width) : null,
      row1W: row1 ? Math.round(row1.width) : null,
    }
  })

  await act(async () => { root.render(renderFiles(false, ["/home"])) })
  await paint()
  const before = await measure()

  await act(async () => { root.render(renderFiles(true, ["/home", "/home/alpha"])) })
  await paint()
  const after = await measure()

  assert.deepEqual(after.buttons, before.buttons, "Copy/Cut/Paste/Download/Upload buttons must not shift when Transfers appears")
  assert.equal(after.col1W, before.col1W, "Column 1 width must not snap/resize when Column 2 opens")
  assert.equal(after.row1W, before.row1W, "Column 1 rows must not resize when Column 2 opens")
})

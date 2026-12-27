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

test("row 2723: phone Uninstall App sheet and Machines confirmation/creation buttons meet 44px touch targets while desktop stays compact", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const bundle = await build({
    stdin: {
      contents: `
        import { createElement } from "react"
        import { flushSync } from "react-dom"
        import { createRoot } from "react-dom/client"
        import { ActionButton } from "../design-system/ActionButton.js"
        import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
        import { uninstallAppConfirmStyles } from "./uninstall-app-confirm-styles.js"
        import { machinesStyles } from "./machines/machines-styles.js"
        import UninstallAppConfirm from "./uninstall-app-confirm.js"
        export const styles = phoneWorkSheetStyles + "\\n" + uninstallAppConfirmStyles + "\\n" + machinesStyles
        export function mount(host) {
          const shell = document.createElement("div")
          shell.className = "shell"
          const container = document.createElement("div")
          shell.append(container)
          host.append(shell)
          flushSync(() => {
            createRoot(container).render(createElement("div", null,
              createElement(UninstallAppConfirm, {
                navigator: {},
                host: shell,
                target: {
                  kernelId: "k1",
                  kernelName: "studio-box",
                  installationId: "inst-notes",
                  appId: "notes",
                  name: "Notes",
                },
                onClose: () => {},
                onUninstalled: () => {},
              }),
              createElement("div", { className: "health-confirmation" },
                createElement("p", null, "A Room may already exist on studio-box."),
                createElement("div", { className: "health-confirmation-actions" },
                  createElement("button", { type: "button", className: "workflow-settings-button", "data-action": "health-cancel" }, "Cancel"),
                  createElement("button", { type: "button", className: "button-inverted", "data-action": "health-confirm" }, "Create another Room"),
                ),
              ),
              createElement("div", { className: "pane-machine-creation" },
                createElement("div", { className: "pane-machine-creation-actions" },
                  createElement(ActionButton, { kind: "secondary", "data-action": "machine-create-cancel" }, "Cancel"),
                  createElement(ActionButton, { kind: "inverted", "data-action": "machine-create-retry" }, "Retry"),
                ),
              ),
            ))
          })
        }
      `,
      resolveDir: join(import.meta.dirname, "../../packages/ui-shell/dist/terminal-os"),
    },
    bundle: true,
    write: false,
    format: "iife",
    globalName: "confirmFixture",
    platform: "browser",
    define: { "process.env.NODE_ENV": '"production"', "import.meta.url": '"https://chariox.local/app.js"' },
  })

  await opened.page.setViewportSize({ width: 390, height: 844 })
  await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}</style><div class="terminal-os" id="host"></div>`)
  await opened.page.addScriptTag({ content: bundle.outputFiles[0].text })
  await opened.page.evaluate(() => {
    const s = document.createElement("style")
    s.textContent = globalThis.confirmFixture.styles
    document.head.append(s)
    globalThis.confirmFixture.mount(document.getElementById("host"))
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
      uninstallCheckbox: rect(".uninstall-app-checkbox"),
      uninstallCancel: rect('[data-action="cancel-uninstall-app"]'),
      uninstallConfirm: rect('[data-action="confirm-uninstall-app"]'),
      healthCancel: rect('[data-action="health-cancel"]'),
      healthConfirm: rect('[data-action="health-confirm"]'),
      machineCancel: rect('[data-action="machine-create-cancel"]'),
      machineRetry: rect('[data-action="machine-create-retry"]'),
    }
  })
  assert.equal(phone.overflowX, false, "phone confirmation dialogs must not overflow horizontally")
  for (const [name, box] of Object.entries(phone)) {
    if (name === "overflowX") continue
    assert.ok(box, `expected rendered confirmation control ${name}`)
    assert.ok(box.h >= 44, `phone confirmation ${name} height ${box.h} < 44`)
  }

  await opened.page.setViewportSize({ width: 1440, height: 900 })
  const desktop = await opened.page.evaluate(() => ({
    uninstallConfirmH: Math.round(document.querySelector('[data-action="confirm-uninstall-app"]').getBoundingClientRect().height),
    healthConfirmH: Math.round(document.querySelector('[data-action="health-confirm"]').getBoundingClientRect().height),
    machineRetryH: Math.round(document.querySelector('[data-action="machine-create-retry"]').getBoundingClientRect().height),
  }))
  assert.ok(desktop.uninstallConfirmH <= 32, `desktop Uninstall button should stay compact, got ${desktop.uninstallConfirmH}`)
  assert.ok(desktop.healthConfirmH <= 32, `desktop health confirm button should stay compact, got ${desktop.healthConfirmH}`)
  assert.ok(desktop.machineRetryH <= 32, `desktop machine creation Retry should stay compact, got ${desktop.machineRetryH}`)
})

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

test("row 2718: phone App View agent header, Connect fields, and Folder Grants inputs meet 44px touch targets and theme tokens while desktop stays compact", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const bundle = await build({
    stdin: {
      contents: `
        import { createElement } from "react"
        import { flushSync } from "react-dom"
        import { createRoot } from "react-dom/client"
        import { AppButton } from "../../design-system/AppButton.js"
        import { SelectField } from "../../design-system/SelectField.js"
        import { TextField } from "../../design-system/TextField.js"
        import { ToolbarButton } from "../../design-system/ToolbarButton.js"
        import { appViewStyles } from "./app-view-styles.js"
        export const styles = appViewStyles
        export function mount(host) {
          const shell = document.createElement("div")
          shell.className = "shell"
          const container = document.createElement("div")
          shell.append(container)
          host.append(shell)
          flushSync(() => {
            createRoot(container).render(createElement("div", { className: "workspace-app-view" },
              createElement("div", { className: "app-view-recovery app-connect" },
                createElement("span", { className: "app-view-recovery-text" }, "Notes is not connected to api.example.test yet."),
                createElement("form", { className: "app-connect-form" },
                  createElement(SelectField, { value: "", "data-app-connect-entry": "", onChange: () => {} },
                    createElement("option", { value: "" }, "Paste a new one"),
                  ),
                  createElement(TextField, { type: "password", value: "", "data-app-connect-token": "", onChange: () => {} }),
                  createElement("div", { className: "app-view-recovery-actions" },
                    createElement(AppButton, { className: "variant-primary", type: "submit", "data-action": "connect-app-account" }, createElement("span", null, "Connect")),
                  ),
                ),
              ),
              createElement("aside", { className: "app-view-agent-pane placement-right" },
                createElement("div", { className: "app-view-agent-controls" },
                  createElement("span", { className: "app-view-agent-title" }, createElement("span", null, "Assistant")),
                  createElement("div", { className: "app-view-agent-actions" },
                    createElement(ToolbarButton, { className: "window-action", "data-action": "app-agent-pane-menu", label: "Agent pane position", onClick: () => {} }, "⋮"),
                    createElement(ToolbarButton, { className: "window-action", "data-action": "collapse-app-agent-pane", label: "Collapse agent pane", onClick: () => {} }, "−"),
                  ),
                ),
              ),
              createElement("aside", { className: "app-dev-mode-panel app-folder-grants-panel" },
                createElement("form", { className: "app-folder-grant-row" },
                  createElement("div", { className: "app-folder-grant-meta" },
                    createElement("span", null, "Read project notes"),
                    createElement("input", { type: "text", className: "app-dev-mode-input", "data-folder-pending-path": "op-1", placeholder: "~/Notes" }),
                  ),
                  createElement("div", { className: "app-dev-mode-row" },
                    createElement(AppButton, { "data-folder-pending-mode": "read_only", onClick: () => {} }, createElement("span", null, "Read-only")),
                    createElement(AppButton, { className: "variant-primary", type: "submit", "data-folder-pending-approve": "" }, createElement("span", null, "Approve")),
                  ),
                ),
                createElement("form", { className: "app-folder-grants-section" },
                  createElement("input", { type: "text", className: "app-dev-mode-input", "data-folder-grant-path": "", placeholder: "~/Notes" }),
                ),
              ),
            ))
          })
        }
      `,
      resolveDir: join(import.meta.dirname, "../../packages/ui-shell/dist/terminal-os/programs"),
    },
    bundle: true,
    write: false,
    format: "iife",
    globalName: "appViewFixture",
    platform: "browser",
    define: { "process.env.NODE_ENV": '"production"', "import.meta.url": '"https://chariox.local/app.js"' },
  })

  await opened.page.setViewportSize({ width: 390, height: 844 })
  await opened.page.setContent(`<!doctype html><html data-theme="dark"><style>${terminalOsStyles}</style><div class="terminal-os" id="host"></div></html>`)
  await opened.page.addScriptTag({ content: bundle.outputFiles[0].text })
  await opened.page.evaluate(() => {
    const s = document.createElement("style")
    s.textContent = globalThis.appViewFixture.styles
    document.head.append(s)
    globalThis.appViewFixture.mount(document.getElementById("host"))
  })

  const phone = await opened.page.evaluate(() => {
    const rect = sel => {
      const el = document.querySelector(sel)
      if (!el) return null
      const r = el.getBoundingClientRect()
      return { w: Math.round(r.width * 10) / 10, h: Math.round(r.height * 10) / 10 }
    }
    const grantInput = document.querySelector("[data-folder-grant-path]")
    const paperBg = getComputedStyle(document.querySelector(".terminal-os")).getPropertyValue("--paper").trim()
    return {
      overflowX: document.documentElement.scrollWidth > window.innerWidth,
      connectSelect: rect("[data-app-connect-entry]"),
      connectToken: rect("[data-app-connect-token]"),
      connectBtn: rect('[data-action="connect-app-account"]'),
      agentPosMenu: rect('[data-action="app-agent-pane-menu"]'),
      agentCollapse: rect('[data-action="collapse-app-agent-pane"]'),
      pendingPath: rect("[data-folder-pending-path]"),
      grantPath: rect("[data-folder-grant-path]"),
      grantInputBg: grantInput ? getComputedStyle(grantInput).backgroundColor : null,
      paperBg,
    }
  })
  assert.equal(phone.overflowX, false, "phone App View controls must not overflow horizontally")
  assert.notEqual(phone.grantInputBg, "rgb(255, 255, 255)", "dark-theme Folder Grants input must use theme surface, not unstyled white")
  for (const name of ["connectSelect", "connectToken", "connectBtn", "agentPosMenu", "agentCollapse", "pendingPath", "grantPath"]) {
    const box = phone[name]
    assert.ok(box, `expected rendered App View control ${name}`)
    assert.ok(box.h >= 44, `phone App View ${name} height ${box.h} < 44`)
    if (["agentPosMenu", "agentCollapse"].includes(name)) {
      assert.ok(box.w >= 44, `phone App View ${name} width ${box.w} < 44`)
    }
  }

  await opened.page.setViewportSize({ width: 1440, height: 900 })
  const desktop = await opened.page.evaluate(() => ({
    connectSelectH: Math.round(document.querySelector("[data-app-connect-entry]").getBoundingClientRect().height),
    agentCollapseH: Math.round(document.querySelector('[data-action="collapse-app-agent-pane"]').getBoundingClientRect().height),
    grantPathH: Math.round(document.querySelector("[data-folder-grant-path]").getBoundingClientRect().height),
  }))
  assert.ok(desktop.connectSelectH <= 32, `desktop Connect select should stay compact, got ${desktop.connectSelectH}`)
  assert.ok(desktop.agentCollapseH <= 32, `desktop agent collapse should stay compact, got ${desktop.agentCollapseH}`)
  assert.ok(desktop.grantPathH <= 32, `desktop Folder Grants input should stay compact, got ${desktop.grantPathH}`)
})

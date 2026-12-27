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

test("row 2702: phone Settings Accounts controls meet 44px touch targets while desktop stays compact", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const bundle = await build({
    stdin: {
      contents: `
        import { createElement } from "react"
        import { flushSync } from "react-dom"
        import { createRoot } from "react-dom/client"
        import { settingsWindowStyles } from "./settings-window-styles.js"
        import { settingsAccountsStyles } from "./settings-accounts-styles.js"
        import { AccountMenu } from "./settings-account-menu.js"
        const noop = () => {}
        export const styles = settingsWindowStyles + "\\n" + settingsAccountsStyles
        export function mount(host) {
          const shell = document.createElement("div")
          shell.className = "shell"
          const trigger = document.createElement("button")
          trigger.type = "button"
          trigger.textContent = "Trigger"
          const container = document.createElement("div")
          shell.append(trigger, container)
          host.append(shell)
          flushSync(() => {
            createRoot(container).render(createElement("div", null,
              createElement("div", { className: "settings-shell" },
                createElement("div", { className: "settings-window settings-accounts" },
                  createElement("section", { className: "settings-account-group" },
                    createElement("header", { className: "settings-account-group-head" },
                      createElement("h3", { className: "settings-window-section" }, "Demo Provider"),
                      createElement("button", { type: "button", className: "button-secondary button-compact settings-account-add", "data-action": "add-account" }, "Add account"),
                    ),
                    createElement("div", { className: "nav-row-action settings-account" },
                      createElement("div", { className: "settings-account-head" },
                        createElement("div", { className: "inner-list-row status-row settings-account-body" },
                          createElement("div", { className: "settings-account-main" },
                            createElement("span", { className: "settings-account-text" }, createElement("strong", null, "demo-profile"), createElement("small", null, "Sign-in required")),
                            createElement("span", { className: "settings-account-meta" },
                              createElement("button", { type: "button", className: "button-secondary button-compact settings-account-signin", "data-action": "account-sign-in" }, "Sign in"),
                            ),
                          ),
                        ),
                      ),
                    ),
                  ),
                  createElement("button", { type: "button", className: "button-secondary settings-accounts-refresh", "data-action": "refresh-copy-logins" }, "Refresh available logins"),
                  createElement("div", { className: "settings-account-popup" },
                    createElement("div", { className: "settings-account-login-links" },
                      createElement("a", { className: "button-inverted", href: "https://example.test/auth", "data-action": "open-provider-sign-in" }, "Open provider sign-in"),
                      createElement("button", { type: "button", className: "button-secondary", "data-action": "copy-provider-sign-in" }, "Copy link"),
                    ),
                    createElement("form", { className: "settings-account-input" },
                      createElement("input", { className: "ui-input", type: "password", "aria-label": "Sign-in input" }),
                      createElement("button", { type: "submit", className: "button-inverted settings-account-send" }, "Send"),
                    ),
                    createElement("form", { className: "settings-account-input" },
                      createElement("select", { className: "ui-select", "aria-label": "Use a Vault entry" }, createElement("option", { value: "" }, "Use a Vault entry")),
                      createElement("button", { type: "submit", className: "button-inverted settings-account-send" }, "Use"),
                    ),
                  ),
                  createElement("fieldset", { className: "settings-account-app-choice" },
                    createElement("label", null, createElement("input", { type: "checkbox" }), createElement("span", null, "Allow provider login")),
                  ),
                ),
              ),
              createElement(AccountMenu, {
                trigger,
                name: "demo-profile",
                chosen: false,
                usable: true,
                alert: { unit: "window_percent", threshold: 80 },
                onChoose: noop,
                onRename: noop,
                onSetAlert: async () => {},
                onClose: noop,
              }),
            ))
          })
        }
      `,
      resolveDir: join(import.meta.dirname, "../../packages/ui-shell/dist/terminal-os"),
    },
    bundle: true,
    write: false,
    format: "iife",
    globalName: "accountsFixture",
    platform: "browser",
    define: { "process.env.NODE_ENV": '"production"', "import.meta.url": '"https://chariox.local/app.js"' },
  })

  await opened.page.setViewportSize({ width: 390, height: 844 })
  await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}</style><div class="terminal-os" id="host"></div>`)
  await opened.page.addScriptTag({ content: bundle.outputFiles[0].text })
  await opened.page.evaluate(() => {
    const s = document.createElement("style")
    s.textContent = globalThis.accountsFixture.styles
    document.head.append(s)
    globalThis.accountsFixture.mount(document.getElementById("host"))
  })
  // Click "Edit usage alert" in the real AccountMenu to render the live .account-alert-form
  await opened.page.locator('[data-account-action="usage-alert"]').click()
  await opened.page.locator('[data-account-alert-input]').waitFor({ state: "visible", timeout: 5000 })

  const phone = await opened.page.evaluate(() => {
    const rect = sel => {
      const el = document.querySelector(sel)
      if (!el) return null
      const r = el.getBoundingClientRect()
      return { w: Math.round(r.width * 10) / 10, h: Math.round(r.height * 10) / 10 }
    }
    return {
      overflowX: document.documentElement.scrollWidth > window.innerWidth,
      addAccount: rect('[data-action="add-account"]'),
      signIn: rect('[data-action="account-sign-in"]'),
      refreshCopies: rect('[data-action="refresh-copy-logins"]'),
      openSignInLink: rect('[data-action="open-provider-sign-in"]'),
      copySignInLink: rect('[data-action="copy-provider-sign-in"]'),
      signInInput: rect('input[aria-label="Sign-in input"]'),
      signInSend: rect('.settings-account-input button[type="submit"]'),
      vaultSelect: rect('select[aria-label="Use a Vault entry"]'),
      appChoiceLabel: rect(".settings-account-app-choice label"),
      alertInput: rect("[data-account-alert-input]"),
      alertSet: rect('[data-action="save-account-alert"]'),
      alertClear: rect('[data-action="clear-account-alert"]'),
    }
  })
  assert.equal(phone.overflowX, false, "phone Settings Accounts must not overflow horizontally")
  for (const [name, box] of Object.entries(phone)) {
    if (name === "overflowX") continue
    assert.ok(box, `expected rendered Accounts control ${name}`)
    assert.ok(box.h >= 44, `phone Accounts ${name} height ${box.h} < 44`)
    if (name === "alertSet" || name === "alertClear") {
      assert.ok(box.w >= 44, `phone Accounts ${name} width ${box.w} < 44`)
    }
  }

  await opened.page.setViewportSize({ width: 1440, height: 900 })
  const desktop = await opened.page.evaluate(() => ({
    addAccountH: Math.round(document.querySelector('[data-action="add-account"]').getBoundingClientRect().height),
    signInH: Math.round(document.querySelector('[data-action="account-sign-in"]').getBoundingClientRect().height),
    alertSetH: Math.round(document.querySelector('[data-action="save-account-alert"]').getBoundingClientRect().height),
  }))
  assert.ok(desktop.addAccountH <= 32, `desktop Add account should stay compact, got ${desktop.addAccountH}`)
  assert.ok(desktop.signInH <= 32, `desktop Sign in should stay compact, got ${desktop.signInH}`)
  assert.ok(desktop.alertSetH <= 32, `desktop alert Set button should stay compact, got ${desktop.alertSetH}`)
})

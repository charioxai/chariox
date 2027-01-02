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

test("row 2698: phone Environment window controls meet 44px touch targets while desktop stays compact", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const bundle = await build({
    stdin: {
      contents: `
        import { createElement } from "react"
        import { flushSync } from "react-dom"
        import { createRoot } from "react-dom/client"
        import { environmentStyles } from "./environment-styles.js"
        import { vaultStyles } from "./programs/vault-styles.js"
        import { AddFileRow, AddSecretRow, EnvironmentEmpty, EnvironmentRow, EnvironmentSection, ProposalRow } from "./environment-parts.js"
        const noop = () => {}
        const proposal = { id: "p1", field: "secret", change: "add", text: "STRIPE_KEY", evidence: { path: ".env.example", excerpt: "STRIPE_KEY=" } }
        export const styles = vaultStyles + "\\n" + environmentStyles
        export function mount(host) {
          flushSync(() => {
            createRoot(host).render(createElement("div", { className: "vault-design env-design", "data-environment-window": "" },
              createElement("section", { className: "vault-credentials-page" },
                createElement("div", { className: "env-toolbar", role: "toolbar" },
                  createElement("div", { className: "env-toolbar-left" }, createElement("span", { className: "env-state" }, "Ready")),
                  createElement("div", { className: "env-toolbar-right" },
                    createElement("button", { type: "button", className: "button-secondary", "data-test": "update" }, "Update"),
                    createElement("button", { type: "button", className: "button-inverted", "data-test": "run-setup" }, "Run setup"),
                  ),
                ),
                createElement(EnvironmentSection, {
                  label: "Secrets",
                  action: createElement("button", { type: "button", className: "button-secondary button-compact", "data-test": "add-secret" }, "Add secret"),
                },
                  createElement("div", { className: "env-rows", role: "list" },
                    createElement(EnvironmentRow, { name: "API_TOKEN", status: "Missing here", missing: true, importHere: noop, remove: noop }),
                    createElement(ProposalRow, { proposal, accept: noop, dismiss: noop }),
                    createElement(AddSecretRow, {
                      add: async () => true,
                      addFromVault: async () => true,
                      entriesFor: async () => [{ id: "v1", name: "Studio API Token" }],
                      cancel: noop,
                    }),
                    createElement(AddFileRow, { add: async () => true, cancel: noop }),
                  ),
                ),
                createElement(EnvironmentEmpty, { project: "Demo", drafting: false, note: null, draft: noop, stop: noop }),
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
    globalName: "envFixture",
    platform: "browser",
    define: { "process.env.NODE_ENV": '"production"', "import.meta.url": '"https://chariox.local/app.js"' },
  })

  await opened.page.setViewportSize({ width: 390, height: 844 })
  await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}</style><div class="terminal-os" id="host"></div>`)
  await opened.page.addScriptTag({ content: bundle.outputFiles[0].text })
  await opened.page.evaluate(() => {
    const s = document.createElement("style")
    s.textContent = globalThis.envFixture.styles
    document.head.append(s)
    globalThis.envFixture.mount(document.getElementById("host"))
  })
  // Trigger the Vault entry <select> inside AddSecretRow by entering a valid env var name
  await opened.page.locator('input[aria-label="Secret name"]').fill("API_KEY")
  await opened.page.locator('select[aria-label="Vault entry"]').waitFor({ state: "visible", timeout: 5000 })

  const phone = await opened.page.evaluate(() => {
    const rect = sel => {
      const el = document.querySelector(sel)
      if (!el) return null
      const r = el.getBoundingClientRect()
      return { w: Math.round(r.width * 10) / 10, h: Math.round(r.height * 10) / 10 }
    }
    return {
      overflowX: document.documentElement.scrollWidth > window.innerWidth,
      updateBtn: rect('[data-test="update"]'),
      runSetupBtn: rect('[data-test="run-setup"]'),
      addSecretHeadBtn: rect('[data-test="add-secret"]'),
      importBtn: rect('[aria-label="Import API_TOKEN here"]'),
      removeBtn: rect('[aria-label="Remove API_TOKEN"]'),
      acceptBtn: rect('[aria-label="Accept STRIPE_KEY"]'),
      dismissBtn: rect('[aria-label="Dismiss STRIPE_KEY"]'),
      secretNameInput: rect('input[aria-label="Secret name"]'),
      vaultSelect: rect('select[aria-label="Vault entry"]'),
      secretValueInput: rect('input[aria-label="Secret value"]'),
      secretAddSubmit: rect('form[aria-label="Add secret"] button[type="submit"]'),
      secretCancelBtn: rect('form[aria-label="Add secret"] [aria-label="Cancel"]'),
      filePathInput: rect('input[aria-label="File path"]'),
      fileAddSubmit: rect('form[aria-label="Add file"] button[type="submit"]'),
      draftEmptyBtn: rect('.env-empty button'),
    }
  })
  assert.equal(phone.overflowX, false, "phone Environment window must not overflow horizontally")
  for (const [name, box] of Object.entries(phone)) {
    if (name === "overflowX") continue
    assert.ok(box, `expected rendered Environment control ${name}`)
    assert.ok(box.h >= 44, `phone Environment ${name} height ${box.h} < 44`)
    if (["importBtn", "removeBtn", "acceptBtn", "dismissBtn", "secretCancelBtn"].includes(name)) {
      assert.ok(box.w >= 44, `phone Environment ${name} width ${box.w} < 44`)
    }
  }
  assert.ok(phone.secretValueInput.w >= 120, `phone Secret value input must not be crushed, got width ${phone.secretValueInput.w}`)

  // Intermediate narrow width (650px: <= 700px phone query, > 608px container query): row cells stay stacked with 44px remove column
  await opened.page.setViewportSize({ width: 650, height: 844 })
  const mid = await opened.page.evaluate(() => {
    const status = document.querySelector(".env-row .env-cell-status").getBoundingClientRect()
    const remove = document.querySelector('.env-row [aria-label="Remove API_TOKEN"]').getBoundingClientRect()
    return { statusW: Math.round(status.width), removeW: Math.round(remove.width), removeH: Math.round(remove.height) }
  })
  assert.ok(mid.statusW >= 400, `650px Environment status cell must span the main column, got ${mid.statusW}`)
  assert.ok(mid.removeW >= 44 && mid.removeH >= 44, `650px Environment remove button must stay >= 44px, got ${mid.removeW}x${mid.removeH}`)

  await opened.page.setViewportSize({ width: 1440, height: 900 })
  const desktop = await opened.page.evaluate(() => ({
    runSetupH: Math.round(document.querySelector('[data-test="run-setup"]').getBoundingClientRect().height),
    removeH: Math.round(document.querySelector('[aria-label="Remove API_TOKEN"]').getBoundingClientRect().height),
    secretNameH: Math.round(document.querySelector('input[aria-label="Secret name"]').getBoundingClientRect().height),
  }))
  assert.ok(desktop.runSetupH <= 32, `desktop Run setup should stay compact, got ${desktop.runSetupH}`)
  assert.ok(desktop.removeH <= 32, `desktop Remove icon should stay compact, got ${desktop.removeH}`)
  assert.ok(desktop.secretNameH <= 32, `desktop Secret name input should stay compact, got ${desktop.secretNameH}`)
})

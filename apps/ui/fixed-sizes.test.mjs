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

test("row 1600: pressing buttons that switch labels never resizes the button or shifts sibling controls", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const { vaultStyles } = await import("@chariox/ui-shell/terminal-os/programs/vault-styles")
  const { uninstallAppConfirmStyles } = await import("@chariox/ui-shell/terminal-os/uninstall-app-confirm-styles")
  const bundle = await build({
    stdin: {
      contents: `
        import React from "react"
        import { createRoot } from "react-dom/client"
        import { paintTheme } from "./theme-paint.js"
        import { SecretKeyInput } from "./secret-key-input.js"
        import UninstallAppConfirm from "./uninstall-app-confirm.js"
        import { VaultEntryDetail } from "./programs/vault-entry-detail.js"
        export { React, createRoot, paintTheme, SecretKeyInput, UninstallAppConfirm, VaultEntryDetail }
      `,
      resolveDir: join(import.meta.dirname, "../../packages/ui-shell/dist/terminal-os"),
      loader: "tsx",
    },
    bundle: true,
    write: false,
    format: "iife",
    globalName: "steadySuite",
    platform: "browser",
    define: { "process.env.NODE_ENV": '"production"' },
  })
  for (const [width, height, themeId] of [[1440, 900, "opal-light"], [390, 844, "opal-dark"]]) {
    await opened.page.setViewportSize({ width, height })
    await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}${vaultStyles}${uninstallAppConfirmStyles}</style><div class="terminal-os" id="host"><div id="app"></div></div>`)
    await opened.page.addScriptTag({ content: bundle.outputFiles[0].text })
    await opened.page.evaluate(theme => {
      const { React, createRoot, paintTheme, SecretKeyInput, UninstallAppConfirm, VaultEntryDetail } = globalThis.steadySuite
      paintTheme(document.getElementById("host"), theme)
      Object.defineProperty(navigator, "clipboard", {
        value: { readText: async () => { throw new Error("denied") }, writeText: async () => {} },
        configurable: true,
      })
      const entry = {
        id: "c1", name: "API key", kind: "API key", vaultKey: "k1", ownerCreated: true, editableUse: false,
        usage: "Deploy", hosts: [], uses: [], createdAt: 1, updatedAt: null, roomId: null, provider: null,
      }
      const fakeModel = { reveal: async () => ({ ok: true, value: "tok" }), activity: async () => ({ ok: true, events: [] }), replace: async () => ({ ok: true }), remove: async () => ({ ok: true }), updateUse: async () => ({ ok: true }) }
      const fakeNav = { requestKernel: () => new Promise(() => {}), watchKernelResource: () => () => {} }
      function Harness() {
        const [showUninstall, setShowUninstall] = React.useState(false)
        globalThis.openUninstall = () => setShowUninstall(true)
        return React.createElement("div", null,
          React.createElement("div", { className: "workflow-settings", style: { maxWidth: "460px" } },
            React.createElement(SecretKeyInput, { ariaLabel: "API key" }),
          ),
          React.createElement("div", { className: "vault-design", style: { maxWidth: "560px" } },
            React.createElement(VaultEntryDetail, { entry, model: fakeModel, kernel: { id: "k1", name: "Box", projects: [] }, busy: false, connected: true, onLocked: () => {} }),
          ),
          showUninstall ? React.createElement(UninstallAppConfirm, {
            navigator: fakeNav,
            target: { kernelId: "k1", kernelName: "Box", installationId: "i1", appId: "app", name: "Sheets" },
            host: document.getElementById("host"),
            onClose: () => {},
            onUninstalled: () => {},
          }) : null,
        )
      }
      createRoot(document.getElementById("app")).render(React.createElement(Harness))
    })
    const box = sel => opened.page.locator(sel).first().boundingBox()
    await opened.page.locator('[data-action="paste-secret"]').waitFor({ state: "visible" })
    const bPaste = await box('[data-action="paste-secret"]')
    const bInput = await box('[data-secret-key-input]')
    const bCopy = await box('[data-vault-copy]')
    const bAct = await box('[data-vault-activity]')
    await opened.page.locator('[data-action="paste-secret"]').click()
    await opened.page.locator('[data-vault-copy]').click()
    await opened.page.waitForFunction(() => document.querySelector('[data-action="paste-secret"]')?.textContent === "Blocked" && document.querySelector('[data-vault-copy]')?.textContent === "Copied")
    const aPaste = await box('[data-action="paste-secret"]')
    const aInput = await box('[data-secret-key-input]')
    const aCopy = await box('[data-vault-copy]')
    const aAct = await box('[data-vault-activity]')
    assert.ok(Math.abs(aPaste.width - bPaste.width) <= 0.5, `${width} ${themeId} Paste width changed: ${bPaste.width} -> ${aPaste.width}`)
    assert.ok(Math.abs(aInput.width - bInput.width) <= 0.5, `${width} ${themeId} SecretKeyInput width changed: ${bInput.width} -> ${aInput.width}`)
    assert.ok(Math.abs(aCopy.width - bCopy.width) <= 0.5, `${width} ${themeId} Vault Copy width changed: ${bCopy.width} -> ${aCopy.width}`)
    assert.ok(Math.abs(aAct.x - bAct.x) <= 0.5, `${width} ${themeId} Vault Activity shifted: ${bAct.x} -> ${aAct.x}`)

    await opened.page.evaluate(() => globalThis.openUninstall())
    await opened.page.locator('[data-action="confirm-uninstall-app"]').waitFor({ state: "visible" })
    const bUninst = await box('[data-action="confirm-uninstall-app"]')
    const bCancel = await box('[data-action="cancel-uninstall-app"]')
    await opened.page.locator('[data-action="confirm-uninstall-app"]').click()
    await opened.page.waitForFunction(() => document.querySelector('[data-action="confirm-uninstall-app"]')?.textContent === "Uninstalling…")
    const aUninst = await box('[data-action="confirm-uninstall-app"]')
    const aCancel = await box('[data-action="cancel-uninstall-app"]')
    assert.ok(Math.abs(aUninst.width - bUninst.width) <= 0.5, `${width} ${themeId} Uninstall width changed: ${bUninst.width} -> ${aUninst.width}`)
    assert.ok(Math.abs(aCancel.x - bCancel.x) <= 0.5, `${width} ${themeId} Cancel shifted: ${bCancel.x} -> ${aCancel.x}`)
  }
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { appViewStyles } from "./app-view-styles.js"
import { vaultStyles } from "./vault-styles.js"
import { terminalOsStyles } from "../styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("App View Copy draft and Vault Delete confirm buttons keep constant width when pressed", async t => {
  const executablePath = chromiumPath()
  if (!executablePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
    return t.skip("Chromium unavailable")
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  for (const width of [1200, 390]) {
    const page = await browser.newPage({ viewport: { width, height: 800 }, reducedMotion: "reduce" })
    const html = (active: boolean) => `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${appViewStyles}${vaultStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div style="display:flex;flex-direction:column;align-items:flex-start;gap:12px">
        <div class="workspace-app-view">
          <div class="app-view-recovery-actions" style="display:flex;gap:8px">
            <button type="button" class="app-view-footer-btn" data-recovery-action="copy"><span>${active ? "Copied" : "Copy draft"}</span></button>
            <button type="button" class="app-view-footer-btn variant-danger" data-recovery-action="discard"><span>Discard draft</span></button>
          </div>
        </div>
        <footer class="dialog-actions" style="display:flex;gap:8px">
          <button type="button" class="button-secondary">Cancel</button>
          <button type="button" class="button-danger" data-solid="true" data-vault-delete-confirm>${active ? "Deleting…" : "Delete"}</button>
        </footer>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => ({
      copyDraft: Math.round(document.querySelector('[data-recovery-action="copy"]')!.getBoundingClientRect().width),
      discardX: Math.round(document.querySelector('[data-recovery-action="discard"]')!.getBoundingClientRect().x),
      vaultDelete: Math.round(document.querySelector("[data-vault-delete-confirm]")!.getBoundingClientRect().width),
    }))

    await page.setContent(html(false))
    const idle = await measure()
    await page.setContent(html(true))
    const pressed = await measure()
    await page.close()

    assert.ok(idle.copyDraft < 200 && idle.vaultDelete < 200, `width=${width}: buttons must shrink-wrap: ${JSON.stringify(idle)}`)
    assert.deepEqual(pressed, idle, `width=${width}: button widths and neighbor x must stay identical on press: ${JSON.stringify({ idle, pressed })}`)
  }
})

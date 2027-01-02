// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../styles/tokens.js"
import { settingsAccountsStyles } from "./settings-accounts-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Cloud account Sign out and Login dialog Cancel/Close buttons keep constant width", async t => {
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
    const html = (problem: boolean, done: boolean) => `<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${settingsAccountsStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div style="display:flex;flex-direction:column;gap:16px;width:360px">
        <section data-cloud-account style="display:grid;justify-items:start">
          <button type="button" class="button-secondary settings-accounts-refresh" data-action="sign-out">${problem ? "Try again" : "Sign out"}</button>
        </section>
        <div class="app-popup-body" data-account-login>
          <footer class="dialog-actions">
            <button type="button" class="button-secondary" data-login-close>${done ? "Close" : "Cancel"}</button>
            <button type="button" class="button-inverted">Retry</button>
          </footer>
        </div>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => ({
      signOutW: Math.round(document.querySelector('[data-action="sign-out"]')!.getBoundingClientRect().width),
      closeW: Math.round(document.querySelector("[data-login-close]")!.getBoundingClientRect().width),
    }))

    await page.setContent(html(false, false))
    const initial = await measure()
    await page.setContent(html(true, true))
    const after = await measure()
    await page.close()

    assert.ok(initial.signOutW < 200 && initial.closeW < 200, `width=${width}: buttons must shrink-wrap: ${JSON.stringify(initial)}`)
    assert.deepEqual(after, initial, `width=${width}: button widths must stay identical across error/close states: ${JSON.stringify({ initial, after })}`)
  }
})

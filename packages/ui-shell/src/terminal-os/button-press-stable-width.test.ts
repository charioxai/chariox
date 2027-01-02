// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { vaultStyles } from "./programs/vault-styles.js"
import { settingsAccountsStyles } from "./settings-accounts-styles.js"
import { settingsWindowStyles } from "./settings-window-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Vault Copy, Settings Accounts Send, and Software Updates Copy command buttons keep constant width when pressed", async t => {
  const executablePath = chromiumPath()
  if (!executablePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
    return t.skip("Chromium unavailable")
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 1200, height: 800 }, reducedMotion: "reduce" })

  const html = (active: boolean) => `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${vaultStyles}${settingsAccountsStyles}${settingsWindowStyles}</style></head><body>
    <div class="terminal-os"><div class="shell"><div style="display:flex;flex-direction:column;align-items:flex-start;gap:8px;width:600px">
      <div class="vault-secret-line" style="width:100%"><div class="vault-value-field"></div><button type="button" class="window-action vault-reveal"></button><button type="button" class="button-inverted" data-vault-copy>${active ? "Copied" : "Copy"}</button></div>
      <div class="vault-secret-line" data-vault-username-row style="width:100%"><div class="vault-value-field"></div><button type="button" class="button-inverted" data-vault-copy-username>${active ? "Copied" : "Copy"}</button></div>
      <div class="settings-account-input" style="display:flex;gap:8px"><button type="submit" class="button-inverted settings-account-send">${active ? '<span class="agent-dot working"></span><span>Checking…</span>' : "Send"}</button></div>
      <div><button type="button" class="button-secondary" data-action="copy-manual-update">${active ? "Copied" : "Copy command"}</button></div>
    </div></div></div></body></html>`

  const widths = () => page.evaluate(() => ({
    vaultCopy: Math.round(document.querySelector("[data-vault-copy]")!.getBoundingClientRect().width),
    vaultUser: Math.round(document.querySelector("[data-vault-copy-username]")!.getBoundingClientRect().width),
    accountSend: Math.round(document.querySelector(".settings-account-send")!.getBoundingClientRect().width),
    manualCopy: Math.round(document.querySelector('[data-action="copy-manual-update"]')!.getBoundingClientRect().width),
  }))

  await page.setContent(html(false))
  const idle = await widths()
  await page.setContent(html(true))
  const pressed = await widths()

  assert.ok(idle.vaultCopy < 200 && idle.vaultUser < 200 && idle.accountSend < 200 && idle.manualCopy < 200, `buttons must shrink-wrap, not stretch: ${JSON.stringify(idle)}`)
  assert.deepEqual(pressed, idle, `button widths must stay identical between idle and pressed states: ${JSON.stringify({ idle, pressed })}`)
})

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

test("Settings Accounts top-agent usage details and device codes use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${settingsAccountsStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="settings-accounts">
        <span class="settings-account-top-agent-detail" data-usage>42% · $1.20</span>
        <code class="settings-account-code" data-code>ABCD-1234</code>
      </div></div></div></body></html>`)

    const nums = await page.evaluate(() => ({
      usage: getComputedStyle(document.querySelector("[data-usage]")!).fontVariantNumeric,
      code: getComputedStyle(document.querySelector("[data-code]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(nums.usage, "tabular-nums", `width=${width}: .settings-account-top-agent-detail must use tabular-nums`)
    assert.equal(nums.code, "tabular-nums", `width=${width}: .settings-account-code must use tabular-nums`)
  }
})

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

test("Settings account summary lines and stale usage badges use tabular numerals", async t => {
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
        <div class="settings-account"><span class="settings-account-text">
          <strong>Work</strong>
          <small data-summary>72% used · resets in 3h 14m<span class="settings-account-usage-stale" data-stale>12m ago</span></small>
        </span></div>
      </div></div></div></body></html>`)

    const res = await page.evaluate(() => ({
      summary: getComputedStyle(document.querySelector("[data-summary]")!).fontVariantNumeric,
      stale: getComputedStyle(document.querySelector("[data-stale]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.summary, "tabular-nums", `width=${width}: .settings-account-text > small must use tabular-nums`)
    assert.equal(res.stale, "tabular-nums", `width=${width}: .settings-account-usage-stale must use tabular-nums`)
  }
})

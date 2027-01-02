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

test("Settings account action buttons and stale usage badge stay single-line on narrow viewports", async t => {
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
      <div class="terminal-os"><div class="shell"><div class="settings-accounts" style="width:90px">
        <button type="button" class="settings-account-add" data-add>Add account</button>
        <span class="settings-account-usage-stale" data-stale>12m ago</span>
      </div></div></div></body></html>`)

    const res = await page.evaluate(() => {
      const add = document.querySelector("[data-add]")!
      const stale = document.querySelector("[data-stale]")!
      return {
        addWs: getComputedStyle(add).whiteSpace,
        addH: Math.round(add.getBoundingClientRect().height),
        staleWs: getComputedStyle(stale).whiteSpace,
        staleH: Math.round(stale.getBoundingClientRect().height),
      }
    })
    await page.close()

    assert.equal(res.addWs, "nowrap", `width=${width}: .settings-account-add must use white-space: nowrap`)
    assert.ok(res.addH <= 36, `width=${width}: .settings-account-add must stay single-line (got ${res.addH}px)`)
    assert.equal(res.staleWs, "nowrap", `width=${width}: .settings-account-usage-stale must use white-space: nowrap`)
    assert.ok(res.staleH <= 28, `width=${width}: .settings-account-usage-stale must stay single-line (got ${res.staleH}px)`)
  }
})

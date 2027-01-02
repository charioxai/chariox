// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../styles/tokens.js"
import { terminalOsStyles } from "../styles.js"
import { vaultStyles } from "./vault-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Vault entry detail and delete confirmation facts use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${vaultStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="vault-design">
        <div class="vault-entry-detail"><dl><div><dt>Created</dt><dd data-detail-dd>2027-01-02 17:45</dd></div></dl></div>
        <div class="vault-delete-confirm"><dl><div><dt>Last used</dt><dd data-confirm-dd>2027-01-02 17:50</dd></div></dl></div>
      </div></div></div></body></html>`)

    const res = await page.evaluate(() => ({
      detail: getComputedStyle(document.querySelector("[data-detail-dd]")!).fontVariantNumeric,
      confirm: getComputedStyle(document.querySelector("[data-confirm-dd]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.detail, "tabular-nums", `width=${width}: .vault-entry-detail dd must use tabular-nums`)
    assert.equal(res.confirm, "tabular-nums", `width=${width}: .vault-delete-confirm dd must use tabular-nums`)
  }
})

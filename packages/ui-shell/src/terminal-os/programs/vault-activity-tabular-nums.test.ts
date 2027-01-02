// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../styles/tokens.js"
import { terminalOsStyles } from "../styles.js"
import { inventoryTableStyles } from "../table-styles.js"
import { vaultStyles } from "./vault-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Vault activity popup numeric timestamps keep tabular numerals without wrapping", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${inventoryTableStyles}${vaultStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="app-popup-body" data-vault-value-activity>
        <table class="inventory-table" data-table-compact="true"><tbody><tr><td data-numeric="true" data-ts>2027-01-02 18:15</td><td>Filled into github.com</td></tr></tbody></table>
      </div></div></div></body></html>`)

    const res = await page.evaluate(() => {
      const s = getComputedStyle(document.querySelector("[data-ts]")!)
      return { fvn: s.fontVariantNumeric, ws: s.whiteSpace }
    })
    await page.close()

    assert.equal(res.fvn, "tabular-nums", `width=${width}: [data-vault-value-activity] td[data-numeric="true"] must use tabular-nums`)
    assert.equal(res.ws, "nowrap", `width=${width}: [data-vault-value-activity] td[data-numeric="true"] must not wrap`)
  }
})

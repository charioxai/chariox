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

test("Vault toolbar lease countdown uses tabular numerals", async t => {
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
      <div class="terminal-os"><div class="shell"><div class="vault-window-body"><div class="vault-window-toolbar">
        <span class="vault-state"><strong>Unlocked</strong><span class="vault-lease" data-lease>· locks in 14m</span></span>
      </div></div></div></div></body></html>`)

    const fvn = await page.evaluate(() => getComputedStyle(document.querySelector("[data-lease]")!).fontVariantNumeric)
    await page.close()

    assert.equal(fvn, "tabular-nums", `width=${width}: .vault-lease must use tabular-nums`)
  }
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../styles/tokens.js"
import { lockScreenStyles } from "./lock-screen-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Lock screen lockout notice and emergency number pills use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${lockScreenStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="device-lock-screen">
        <p class="device-lock-notice is-error" data-notice>Try again in 45s</p>
        <div class="device-lock-emergency-pills"><button type="button" class="device-lock-emergency-pill" data-pill>112</button></div>
      </div></div></div></body></html>`)

    const res = await page.evaluate(() => ({
      notice: getComputedStyle(document.querySelector("[data-notice]")!).fontVariantNumeric,
      pill: getComputedStyle(document.querySelector("[data-pill]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.notice, "tabular-nums", `width=${width}: .device-lock-notice must use tabular-nums`)
    assert.equal(res.pill, "tabular-nums", `width=${width}: .device-lock-emergency-pill must use tabular-nums`)
  }
})

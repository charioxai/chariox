// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../styles/tokens.js"
import { settingsDeviceStyles } from "./settings-device-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Software update status and Wi-Fi network list readouts use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${settingsDeviceStyles}</style></head><body>
      <div class="terminal-os"><div class="shell">
        <div class="status-row software-update-row"><span class="software-update-status" data-update>Downloading 42%</span></div>
        <div class="wifi-network-meta"><span>Studio Wi-Fi</span><small class="nav-row-count" data-wifi>84% · 5 GHz</small></div>
      </div></div></body></html>`)

    const res = await page.evaluate(() => ({
      update: getComputedStyle(document.querySelector("[data-update]")!).fontVariantNumeric,
      wifi: getComputedStyle(document.querySelector("[data-wifi]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.update, "tabular-nums", `width=${width}: .software-update-status must use tabular-nums`)
    assert.equal(res.wifi, "tabular-nums", `width=${width}: .wifi-network-meta > .nav-row-count must use tabular-nums`)
  }
})

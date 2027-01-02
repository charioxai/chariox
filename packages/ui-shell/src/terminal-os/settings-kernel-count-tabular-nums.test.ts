// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../styles/tokens.js"
import { settingsWindowStyles } from "./settings-window-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Settings kernel and window count readouts use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${settingsWindowStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="settings-window">
        <small class="nav-row-count" data-window-count>3 signed-in sites</small>
        <div class="settings-kernel"><small class="nav-row-count" data-kernel-count>v0.14.2 · 4 agents</small></div>
      </div></div></div></body></html>`)

    const res = await page.evaluate(() => ({
      winCount: getComputedStyle(document.querySelector("[data-window-count]")!).fontVariantNumeric,
      kernelCount: getComputedStyle(document.querySelector("[data-kernel-count]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.winCount, "tabular-nums", `width=${width}: .settings-window > small.nav-row-count must use tabular-nums`)
    assert.equal(res.kernelCount, "tabular-nums", `width=${width}: .settings-kernel .nav-row-count must use tabular-nums`)
  }
})

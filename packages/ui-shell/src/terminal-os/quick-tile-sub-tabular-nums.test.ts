// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../styles/tokens.js"
import { phoneQuickStyles } from "./phone-quick-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Phone quick settings tile subtitles use tabular numerals", async t => {
  const executablePath = chromiumPath()
  if (!executablePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
    return t.skip("Chromium unavailable")
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const page = await browser.newPage({ viewport: { width: 390, height: 800 }, reducedMotion: "reduce" })
  await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${phoneQuickStyles}</style></head><body>
    <div class="terminal-os"><div class="shell">
      <div class="quick-tiles"><button type="button" class="ds-button quick-tile"><span>Wi-Fi<small data-sub>84% · 5 GHz</small></span></button></div>
    </div></div></body></html>`)

  const fvn = await page.evaluate(() => getComputedStyle(document.querySelector("[data-sub]")!).fontVariantNumeric)
  await page.close()

  assert.equal(fvn, "tabular-nums", ".quick-tile small must use tabular-nums on phone viewport")
})

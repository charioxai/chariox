// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../styles/tokens.js"
import { terminalOsStyles } from "../styles.js"
import { appViewStyles } from "./app-view-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("App view footer status and dev mode metadata use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${appViewStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="workspace-app-view">
        <div class="app-view-footer"><span class="app-view-footer-status" data-status>3 items · 18:10</span></div>
        <div class="app-dev-mode-panel"><small class="app-dev-mode-meta" data-meta>Pushed at 18:10:04</small></div>
      </div></div></div></body></html>`)

    const res = await page.evaluate(() => ({
      status: getComputedStyle(document.querySelector("[data-status]")!).fontVariantNumeric,
      meta: getComputedStyle(document.querySelector("[data-meta]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.status, "tabular-nums", `width=${width}: .app-view-footer-status must use tabular-nums`)
    assert.equal(res.meta, "tabular-nums", `width=${width}: .app-dev-mode-meta must use tabular-nums`)
  }
})

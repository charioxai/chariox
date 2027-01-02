// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../styles/tokens.js"
import { projectFlyoutStyles } from "./project-flyout-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Session flyout detail values and branch marks use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${projectFlyoutStyles}</style></head><body>
      <div class="terminal-os"><div class="sidebar-session-flyout"><section class="session-flyout-panel">
        <div class="session-flyout-details"><div class="session-detail-row"><span>Machine</span><strong data-detail>boat-37</strong></div></div>
        <div class="session-branch-entry"><span class="session-branch-mark" data-mark>12</span><strong>Branch</strong></div>
      </section></div></div></body></html>`)

    const res = await page.evaluate(() => ({
      detail: getComputedStyle(document.querySelector("[data-detail]")!).fontVariantNumeric,
      mark: getComputedStyle(document.querySelector("[data-mark]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.detail, "tabular-nums", `width=${width}: .session-detail-row > strong must use tabular-nums`)
    assert.equal(res.mark, "tabular-nums", `width=${width}: .session-branch-mark must use tabular-nums`)
  }
})

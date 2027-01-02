// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../styles/tokens.js"
import { terminalOsStyles } from "../styles.js"
import { notificationCenterStyles } from "./notification-center-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Notification center confirmation preview and approval values use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${notificationCenterStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="center-view">
        <dl class="center-card-preview"><div><dt>Amount</dt><dd data-preview-dd>$42.50</dd></div></dl>
        <div class="center-card-approval-meta"><span class="center-card-approval-label">Port</span><span class="center-card-approval-value" data-approval-val>8080</span></div>
      </div></div></div></body></html>`)

    const res = await page.evaluate(() => ({
      preview: getComputedStyle(document.querySelector("[data-preview-dd]")!).fontVariantNumeric,
      approval: getComputedStyle(document.querySelector("[data-approval-val]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.preview, "tabular-nums", `width=${width}: .center-card-preview dd must use tabular-nums`)
    assert.equal(res.approval, "tabular-nums", `width=${width}: .center-card-approval-value must use tabular-nums`)
  }
})

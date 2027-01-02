// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../styles/tokens.js"
import { overviewStyles } from "./overview-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Overview window card counts and desk delete confirmation counts use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${overviewStyles}</style></head><body>
      <div class="terminal-os"><div class="shell">
        <div class="window-card"><strong>Room A</strong><small data-card-sub>3 agents · 2 working</small></div>
        <div class="desk-delete-confirmation"><span><strong>Delete desk?</strong><small data-confirm-sub>Closes 3 windows</small></span></div>
      </div></div></body></html>`)

    const res = await page.evaluate(() => ({
      cardSub: getComputedStyle(document.querySelector("[data-card-sub]")!).fontVariantNumeric,
      confirmSub: getComputedStyle(document.querySelector("[data-confirm-sub]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.cardSub, "tabular-nums", `width=${width}: .window-card > small must use tabular-nums`)
    assert.equal(res.confirmSub, "tabular-nums", `width=${width}: .desk-delete-confirmation small must use tabular-nums`)
  }
})

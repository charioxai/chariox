// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../../styles/tokens.js"
import { terminalOsStyles } from "../../styles.js"
import { messagesProgramStyles } from "./messages-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Messages bubble timestamps and thread sub-header use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${messagesProgramStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="messages-window">
        <div class="messages-thread-sub" data-sub>+1 555 010 1234</div>
        <div class="messages-bubble-meta" data-meta><span>11:11</span></div>
      </div></div></div></body></html>`)

    const nums = await page.evaluate(() => ({
      sub: getComputedStyle(document.querySelector("[data-sub]")!).fontVariantNumeric,
      meta: getComputedStyle(document.querySelector("[data-meta]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(nums.sub, "tabular-nums", `width=${width}: .messages-thread-sub must use tabular-nums`)
    assert.equal(nums.meta, "tabular-nums", `width=${width}: .messages-bubble-meta must use tabular-nums`)
  }
})

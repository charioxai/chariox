// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../styles/tokens.js"
import { terminalOsStyles } from "../styles.js"
import { machinesStyles } from "./machines-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Machines phone state and detail stats use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${machinesStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="machines-view">
        <div class="machines-phone-row"><span class="machines-phone-main">
          <span class="machines-phone-head"><span class="machines-phone-name">workstation</span><small class="machines-phone-state" data-state>Online · 3 waiting</small></span>
          <small class="machines-phone-detail" data-detail>12% CPU · 4.2 / 16 GB · v0.14.2</small>
        </span></div>
      </div></div></div></body></html>`)

    const res = await page.evaluate(() => ({
      state: getComputedStyle(document.querySelector("[data-state]")!).fontVariantNumeric,
      detail: getComputedStyle(document.querySelector("[data-detail]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.state, "tabular-nums", `width=${width}: .machines-phone-state must use tabular-nums`)
    assert.equal(res.detail, "tabular-nums", `width=${width}: .machines-phone-detail must use tabular-nums`)
  }
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../styles/tokens.js"
import { terminalOsStyles } from "../styles.js"
import { slicesStyles } from "./slices-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Slices progress, meta, and detail values use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${slicesStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="slices-window">
        <div class="slices-meta" data-meta>2 vCPU · 4 GB</div>
        <div class="slices-progress" data-progress>Downloading 42%</div>
        <dd class="slices-detail-value" data-val>10.0.0.12</dd>
      </div></div></div></body></html>`)

    const nums = await page.evaluate(() => ({
      meta: getComputedStyle(document.querySelector("[data-meta]")!).fontVariantNumeric,
      progress: getComputedStyle(document.querySelector("[data-progress]")!).fontVariantNumeric,
      val: getComputedStyle(document.querySelector("[data-val]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(nums.meta, "tabular-nums", `width=${width}: .slices-meta must use tabular-nums`)
    assert.equal(nums.progress, "tabular-nums", `width=${width}: .slices-progress must use tabular-nums`)
    assert.equal(nums.val, "tabular-nums", `width=${width}: .slices-detail-value must use tabular-nums`)
  }
})

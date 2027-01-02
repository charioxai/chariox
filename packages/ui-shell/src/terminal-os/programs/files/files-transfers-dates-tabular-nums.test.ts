// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../../styles/tokens.js"
import { terminalOsStyles } from "../../styles.js"
import { filesStyles, phoneFilesStyles } from "./files-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Files transfer progress, modified dates, drag count, and phone sizes use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${filesStyles}${phoneFilesStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="files-window">
        <span class="files-drag-count" data-drag>3</span>
        <div class="files-list"><table class="inventory-table"><tbody><tr><td>report.pdf</td><td>14.2 KB</td><td data-mod>2027-01-02 17:55</td></tr></tbody></table></div>
        <div class="files-transfers"><div class="files-transfer">
          <div class="files-transfer-line"><span class="files-transfer-state" data-state>62%</span></div>
          <div class="files-transfer-detail" data-detail><span>14.2 MB / 23.0 MB</span><span>12s</span></div>
        </div></div>
        <div class="phone-file-row"><button type="button"><span>report.pdf</span><small data-phone-size>14.2 KB</small></button></div>
      </div></div></div></body></html>`)

    const res = await page.evaluate(() => ({
      drag: getComputedStyle(document.querySelector("[data-drag]")!).fontVariantNumeric,
      mod: getComputedStyle(document.querySelector("[data-mod]")!).fontVariantNumeric,
      state: getComputedStyle(document.querySelector("[data-state]")!).fontVariantNumeric,
      detail: getComputedStyle(document.querySelector("[data-detail]")!).fontVariantNumeric,
      phoneSize: getComputedStyle(document.querySelector("[data-phone-size]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.drag, "tabular-nums", `width=${width}: .files-drag-count must use tabular-nums`)
    assert.equal(res.mod, "tabular-nums", `width=${width}: .files-list Modified column must use tabular-nums`)
    assert.equal(res.state, "tabular-nums", `width=${width}: .files-transfer-state must use tabular-nums`)
    assert.equal(res.detail, "tabular-nums", `width=${width}: .files-transfer-detail must use tabular-nums`)
    if (width <= 700) {
      assert.equal(res.phoneSize, "tabular-nums", `width=${width}: .phone-file-row small must use tabular-nums`)
    }
  }
})

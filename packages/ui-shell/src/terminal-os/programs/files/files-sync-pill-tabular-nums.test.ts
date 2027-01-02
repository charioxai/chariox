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

test("Files sync pill and sync status badges use tabular numerals", async t => {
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
        <div class="files-toolbar"><button type="button" class="button-secondary files-sync-pill" data-pill><span>2 conflicts</span></button></div>
        <div class="files-sync-panel"><span class="files-sync-badge" data-badge><span>Syncing 12 files</span></span></div>
      </div></div></div></body></html>`)

    const res = await page.evaluate(() => ({
      pill: getComputedStyle(document.querySelector("[data-pill]")!).fontVariantNumeric,
      badge: getComputedStyle(document.querySelector("[data-badge]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.pill, "tabular-nums", `width=${width}: .files-sync-pill must use tabular-nums`)
    assert.equal(res.badge, "tabular-nums", `width=${width}: .files-sync-badge must use tabular-nums`)
  }
})

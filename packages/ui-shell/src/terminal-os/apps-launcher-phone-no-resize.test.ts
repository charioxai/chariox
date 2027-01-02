// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { dockStyles } from "./dock-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Apps Launcher phone sheet keeps grid height and tile row height steady while filtering", async t => {
  assert.match(
    phoneWorkSheetStyles,
    /\.terminal-os \.shell \.shell-overlay > \.apps-launcher-sheet\[data-phone-sheet\]\s*\{[^}]*display:\s*flex;[^}]*flex-direction:\s*column;[^}]*overflow:\s*hidden;/,
    "Phone Apps Launcher sheet must use flex-column layout so its grid fills the sheet",
  )
  assert.match(
    phoneWorkSheetStyles,
    /\.terminal-os \.apps-launcher-sheet\[data-phone-sheet\] > \.apps-launcher-grid\s*\{[^}]*flex:\s*1 1 auto;[^}]*min-height:\s*0;[^}]*grid-auto-rows:\s*auto;[^}]*align-content:\s*start;[^}]*overflow:\s*auto;/,
    "Phone Apps Launcher grid must override desktop-icon-grid 1fr rows and scroll internally without resizing",
  )

  const executablePath = chromiumPath()
  if (!executablePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
    return t.skip("Chromium unavailable")
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, reducedMotion: "reduce" })

  const html = (count: number) => `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${dockStyles}${phoneShellStyles}${phoneWorkSheetStyles}</style></head><body>
    <div class="terminal-os"><div class="shell"><div class="shell-overlay" data-has-phone-sheet="true">
      <div class="shortcut-sheet apps-launcher-sheet" data-phone-sheet="" style="--phone-sheet-height: 760px;">
        <div class="phone-sheet-controls" data-has-back="true"><button type="button">Back</button></div>
        <label class="command-search"><input type="search" value="" /></label>
        <div class="desktop-icon-grid apps-launcher-grid">
          ${Array.from({ length: count }, (_, i) => `<div class="desktop-tile desktop-app-tile" data-tile="${i}"><span class="desktop-tile-caption"><strong>App ${i}</strong></span></div>`).join("")}
        </div>
      </div>
    </div></div></div></body></html>`

  const measure = () => page.evaluate(() => {
    const grid = document.querySelector(".apps-launcher-grid")!.getBoundingClientRect()
    const first = document.querySelector('[data-tile="0"]')!.getBoundingClientRect()
    return {
      gridH: Math.round(grid.height),
      firstY: Math.round(first.y),
      firstH: Math.round(first.height),
    }
  })

  await page.setContent(html(12))
  const before = await measure()
  await page.setContent(html(1))
  const after = await measure()

  assert.equal(after.gridH, before.gridH, `apps-launcher-grid height must not resize when filtering: ${before.gridH} -> ${after.gridH}`)
  assert.equal(after.firstY, before.firstY, `first tile y must not jump when filtering: ${before.firstY} -> ${after.firstY}`)
  assert.equal(after.firstH, before.firstH, `first tile height must not stretch via grid-auto-rows 1fr: ${before.firstH} -> ${after.firstH}`)
})

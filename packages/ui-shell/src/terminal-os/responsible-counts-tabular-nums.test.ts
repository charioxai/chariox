// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../styles/tokens.js"
import { responsibleStyles } from "./responsible-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Responsible picker machine and row metadata counts use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${responsibleStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="workflow-responsible-menu">
        <div class="responsible-machine"><span>workstation</span><small data-machine-sub>4 agents</small></div>
        <button type="button" class="nav-row"><span>Room A</span><small data-row-sub>2 online</small></button>
      </div></div></div></body></html>`)

    const res = await page.evaluate(() => ({
      machine: getComputedStyle(document.querySelector("[data-machine-sub]")!).fontVariantNumeric,
      row: getComputedStyle(document.querySelector("[data-row-sub]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.machine, "tabular-nums", `width=${width}: .responsible-machine > small must use tabular-nums`)
    assert.equal(res.row, "tabular-nums", `width=${width}: .workflow-responsible-menu .nav-row > small must use tabular-nums`)
  }
})

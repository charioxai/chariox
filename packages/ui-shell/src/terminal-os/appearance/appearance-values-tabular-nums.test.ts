// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../styles/tokens.js"
import { terminalOsStyles } from "../styles.js"
import { appearanceStyles } from "./appearance-styles.js"
import { customizeStyles } from "./customize-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Appearance value controls and override counts use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${appearanceStyles}${customizeStyles}</style></head><body>
      <div class="terminal-os"><div class="shell">
        <nav class="inner-panel-tabs" data-customize-tree>
          <div class="nav-row-action"><button type="button" class="nav-row-primary"><span>Colours</span><small class="nav-row-count" data-tree-count>12</small></button></div>
        </nav>
        <div class="settings-window workflow-settings appearance-page">
          <button type="button" class="nav-row-primary"><span>Customize</span><small class="nav-row-count" data-page-count>12</small></button>
          <div class="settings-kernel settings-kernel-management-row appearance-row">
            <span class="kernel-choice-name"><span>Radius</span></span>
            <span class="appearance-value"><button type="button" class="workflow-settings-button" data-val-btn><span>12px</span></button></span>
          </div>
          <div class="settings-kernel settings-kernel-management-row appearance-row">
            <span class="kernel-choice-name"><span>Duration</span></span>
            <span class="appearance-value"><input type="text" value="180ms" data-val-input /></span>
          </div>
        </div>
      </div></div></body></html>`)

    const res = await page.evaluate(() => ({
      treeCount: getComputedStyle(document.querySelector("[data-tree-count]")!).fontVariantNumeric,
      pageCount: getComputedStyle(document.querySelector("[data-page-count]")!).fontVariantNumeric,
      valBtn: getComputedStyle(document.querySelector("[data-val-btn]")!).fontVariantNumeric,
      valInput: getComputedStyle(document.querySelector("[data-val-input]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.treeCount, "tabular-nums", `width=${width}: [data-customize-tree] .nav-row-count must use tabular-nums`)
    assert.equal(res.pageCount, "tabular-nums", `width=${width}: .appearance-page > .nav-row-primary > small must use tabular-nums`)
    assert.equal(res.valBtn, "tabular-nums", `width=${width}: .appearance-value > .workflow-settings-button must use tabular-nums`)
    assert.equal(res.valInput, "tabular-nums", `width=${width}: .appearance-value > input must use tabular-nums`)
  }
})

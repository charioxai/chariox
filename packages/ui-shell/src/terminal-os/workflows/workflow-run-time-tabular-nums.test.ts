// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../styles/tokens.js"
import { terminalOsStyles } from "../styles.js"
import { workflowWorkbenchStyles } from "./workflow-workbench-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Workflow run timestamps and trigger next-run times use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${workflowWorkbenchStyles}</style></head><body>
      <div class="terminal-os"><div class="shell">
        <article class="workflow-run-card"><header><span><strong>Completed</strong><small>Manual</small></span><time data-run-time>2027-01-02 17:45</time></header></article>
        <article class="workflow-live-card"><div class="workflow-trigger-row"><span><strong>Every hour</strong><small data-next-run>2027-01-02 18:00</small></span></div></article>
      </div></div></body></html>`)

    const res = await page.evaluate(() => ({
      runTime: getComputedStyle(document.querySelector("[data-run-time]")!).fontVariantNumeric,
      nextRun: getComputedStyle(document.querySelector("[data-next-run]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.runTime, "tabular-nums", `width=${width}: .workflow-run-card time must use tabular-nums`)
    assert.equal(res.nextRun, "tabular-nums", `width=${width}: .workflow-trigger-row small must use tabular-nums`)
  }
})

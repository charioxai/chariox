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

test("Workflow schedule previews and node trace config use tabular numerals", async t => {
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
        <div class="workflow-endpoint-settings"><p data-endpoint-schedule-preview>Next: 2027-01-02 19:00</p></div>
        <div class="workflow-node-trace-config" data-trace><span>3 steps · 4.2s</span></div>
      </div></div></body></html>`)

    const res = await page.evaluate(() => ({
      schedule: getComputedStyle(document.querySelector("[data-endpoint-schedule-preview]")!).fontVariantNumeric,
      trace: getComputedStyle(document.querySelector("[data-trace]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.schedule, "tabular-nums", `width=${width}: [data-endpoint-schedule-preview] must use tabular-nums`)
    assert.equal(res.trace, "tabular-nums", `width=${width}: .workflow-node-trace-config must use tabular-nums`)
  }
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Place 58 phone-model-sheet keeps steady height between Workspace and Select model views", async t => {
  const executablePath = chromiumPath()
  if (!executablePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
    return t.skip("Chromium unavailable")
  }
  await import("./phone-model-sheet.js")
  const styles = [...document.head.querySelectorAll("style")].map(n => n.outerHTML).join("")
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, hasTouch: true, reducedMotion: "reduce" })

  const html = (rows: number) => `<!doctype html><html data-theme="light"><head><meta name="viewport" content="width=device-width,initial-scale=1"><style>${terminalOsStyles}${phoneShellStyles}</style>${styles}</head><body>
    <div class="terminal-os"><div class="shell"><div class="phone-model-sheet-scrim">
      <div class="phone-model-sheet">
        <div class="phone-model-sheet-grabber"></div>
        <div class="phone-model-sheet-header"><span></span><h2 class="phone-model-sheet-title">Workspace</h2><span></span></div>
        <div class="phone-model-sheet-body">${Array.from({ length: rows }, (_, i) => `<div class="phone-model-sheet-row" style="height:48px">Row ${i}</div>`).join("")}</div>
      </div>
    </div></div></div></body></html>`

  const measure = () => page.evaluate(() => ({
    sheetH: Math.round(document.querySelector(".phone-model-sheet")!.getBoundingClientRect().height),
    bodyH: Math.round(document.querySelector(".phone-model-sheet-body")!.getBoundingClientRect().height),
  }))

  await page.setContent(html(1))
  const shortView = await measure()
  await page.setContent(html(12))
  const tallView = await measure()

  assert.deepEqual(tallView, shortView, "phone-model-sheet and its body must keep steady height when switching between Workspace and Select model")
})

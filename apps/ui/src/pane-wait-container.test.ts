// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1600: @container size queries cannot use CSS custom properties (var()); browsers drop the entire rule.
// Proves the narrow-pane wait-list layout (<= 440px, including 390px phone) stacks cleanly and hides optional due text.
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { chromium } from "playwright-core"
import { terminalOsStyles } from "@chariox/ui-shell/terminal-os/styles"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))

test("narrow agent pane @container query stacks wait items and hides optional due text at 390px", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } })

  await page.setContent(`<!doctype html><html><head><meta charset="utf-8"><style>${terminalOsStyles}body{margin:0}</style></head>
    <body><div class="terminal-os" data-theme="light">
      <div class="ap-wait-pinned" style="width:360px;container-type:inline-size">
        <div class="ap-steps">
          <div class="ap-wait-item">
            <div class="ap-wait-item-main">
              <span class="ap-wait-item-label">Waiting for deploy approval</span>
              <span class="ap-wait-item-time"><span class="ap-wait-due-optional">due in </span>3m</span>
            </div>
          </div>
        </div>
      </div>
    </div></body></html>`)

  const styles = await page.evaluate(() => {
    const main = getComputedStyle(document.querySelector(".ap-wait-item-main")!)
    const optional = getComputedStyle(document.querySelector(".ap-wait-due-optional")!)
    const label = getComputedStyle(document.querySelector(".ap-wait-item-label")!)
    return {
      flexDirection: main.flexDirection,
      optionalDisplay: optional.display,
      labelWhiteSpace: label.whiteSpace,
    }
  })

  assert.equal(styles.flexDirection, "column", "narrow pane (<= 440px) must stack .ap-wait-item-main vertically")
  assert.equal(styles.optionalDisplay, "none", "narrow pane (<= 440px) must hide .ap-wait-due-optional")
  assert.equal(styles.labelWhiteSpace, "normal", "narrow pane (<= 440px) must wrap .ap-wait-item-label")
})

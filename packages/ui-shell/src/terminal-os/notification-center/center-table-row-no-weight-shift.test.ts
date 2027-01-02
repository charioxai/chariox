// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../styles/tokens.js"
import { terminalOsStyles } from "../styles.js"
import { notificationCenterStyles } from "./notification-center-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Notification Center table rows keep constant font-weight across aria-selected changes", async t => {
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
    const html = (selected: boolean) => `<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${notificationCenterStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="center-view" style="width:${width === 390 ? 360 : 800}px;container-type:inline-size">
        <table data-inventory-table class="inventory-table"><tbody>
          <tr aria-selected="${selected}">
            <th data-title>Deploy finished</th>
            <td>Production</td>
            <td>2m</td>
          </tr>
        </tbody></table>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => {
      const th = document.querySelector("[data-title]")!
      return {
        weight: getComputedStyle(th).fontWeight,
        height: Math.round(th.getBoundingClientRect().height),
      }
    })

    await page.setContent(html(false))
    const unselected = await measure()
    await page.setContent(html(true))
    const selectedState = await measure()
    await page.close()

    assert.deepEqual(selectedState, unselected, `width=${width}: selecting a Notification Center table row must not change font-weight or height: ${JSON.stringify({ unselected, selectedState })}`)
  }
})

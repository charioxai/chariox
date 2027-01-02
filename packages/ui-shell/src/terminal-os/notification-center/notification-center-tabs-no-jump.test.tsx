// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { machinesStyles } from "../machines/machines-styles.js"
import { phoneShellStyles } from "../phone-shell-styles.js"
import { terminalOsStyles } from "../styles.js"
import { notificationCenterStyles } from "./notification-center-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

for (const viewport of [
  { name: "desktop", width: 1200, height: 800 },
  { name: "phone", width: 390, height: 844 },
]) {
  test(`Place 8 Notification Center tab bar keeps steady height and zero tablist shift with or without trailing action (${viewport.name})`, async t => {
    const executablePath = chromiumPath()
    if (!executablePath) {
      if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
      return t.skip("Chromium unavailable")
    }
    const { chromium } = await import("playwright-core")
    const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
    t.after(() => browser.close())
    const page = await browser.newPage({ viewport: { width: viewport.width, height: viewport.height }, reducedMotion: "reduce" })

    const renderTabs = (withAction: boolean) => `<!doctype html><html data-theme="light"><head><meta name="viewport" content="width=device-width,initial-scale=1"><style>${terminalOsStyles}${phoneShellStyles}${machinesStyles}${notificationCenterStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="machines-view workflow-settings center-view" data-notification-center>
        <div class="view-tabs machines-tabs">
          <div class="machines-tablist" role="tablist">
            <button type="button" class="view-tab" role="tab" aria-selected="${withAction ? "true" : "false"}"><span>Inbox</span></button>
            <button type="button" class="view-tab" role="tab" aria-selected="${withAction ? "false" : "true"}"><span>Subscriptions</span></button>
            <button type="button" class="view-tab" role="tab" aria-selected="false"><span>Sources</span></button>
          </div>
          ${withAction ? '<button type="button" class="window-action machines-action" aria-label="Group">+</button>' : ""}
        </div>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => {
      const bar = document.querySelector(".machines-tabs")!.getBoundingClientRect()
      const list = document.querySelector(".machines-tablist")!.getBoundingClientRect()
      return { barH: Math.round(bar.height), listY: Math.round(list.y), listH: Math.round(list.height) }
    })

    await page.setContent(renderTabs(true))
    const withBtn = await measure()
    await page.setContent(renderTabs(false))
    const withoutBtn = await measure()

    assert.deepEqual(withoutBtn, withBtn, `Notification Center tab bar must not resize or shift when switching tabs (${viewport.name})`)
  })
}

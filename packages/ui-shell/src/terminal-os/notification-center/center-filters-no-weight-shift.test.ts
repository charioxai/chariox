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

test("Notification Center filter menu and pills keep constant width and sibling x when activated", async t => {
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
    const html = (active: boolean) => `<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${notificationCenterStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="center-filters" style="width:360px">
        <button type="button" class="center-filter-menu-button${active ? " is-filtered" : ""}" data-menu><span class="center-filter-menu-label">All sources</span></button>
        <button type="button" class="center-filter-pill${active ? " is-active" : ""}" data-pill-a>Unread</button>
        <button type="button" class="center-filter-pill" data-pill-b>Needs you</button>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => {
      const menu = document.querySelector("[data-menu]")!
      const pillA = document.querySelector("[data-pill-a]")!
      const pillB = document.querySelector("[data-pill-b]")!
      return {
        menuW: Math.round(menu.getBoundingClientRect().width),
        menuWeight: getComputedStyle(menu).fontWeight,
        pillAW: Math.round(pillA.getBoundingClientRect().width),
        pillAWeight: getComputedStyle(pillA).fontWeight,
        pillBX: Math.round(pillB.getBoundingClientRect().x),
      }
    })

    await page.setContent(html(false))
    const off = await measure()
    await page.setContent(html(true))
    const on = await measure()
    await page.close()

    assert.deepEqual(on, off, `width=${width}: activating Notification Center filters must not resize or shift siblings: ${JSON.stringify({ off, on })}`)
  }
})

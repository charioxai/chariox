// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { settingsWindowStyles } from "./settings-window-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Settings > Apps Update, Retry, and Sign out buttons keep constant width while busy", async t => {
  const executablePath = chromiumPath()
  if (!executablePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
    return t.skip("Chromium unavailable")
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 1200, height: 800 }, reducedMotion: "reduce" })

  const html = (busy: boolean) => `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${settingsWindowStyles}</style></head><body>
    <div class="terminal-os"><div class="shell"><div class="settings-window">
      <button type="button" class="button-secondary settings-app-action" data-action="update-installed-app">${busy ? "Updating…" : "Update"}</button>
      <button type="button" class="button-secondary settings-app-action" data-action="retry-app-auto-update">${busy ? "Updating…" : "Try again"}</button>
      <button type="button" class="button-secondary settings-app-action" data-action="sign-out-site">${busy ? "Signing out…" : "Sign out"}</button>
    </div></div></div></body></html>`

  const widths = () => page.evaluate(() => ({
    update: Math.round(document.querySelector('[data-action="update-installed-app"]')!.getBoundingClientRect().width),
    retry: Math.round(document.querySelector('[data-action="retry-app-auto-update"]')!.getBoundingClientRect().width),
    signOut: Math.round(document.querySelector('[data-action="sign-out-site"]')!.getBoundingClientRect().width),
  }))

  await page.setContent(html(false))
  const idle = await widths()
  await page.setContent(html(true))
  const active = await widths()

  assert.deepEqual(active, idle, `Settings > Apps action widths must stay identical while busy: ${JSON.stringify({ idle, active })}`)
})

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

test("Settings > Apps Update and Sign out buttons keep constant width while busy", async t => {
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
    <div class="terminal-os"><div class="shell"><div class="settings-window"><div class="settings-kernels">
      <div class="status-row settings-kernel settings-kernel-management-row settings-app-row">
        <span class="settings-app-identity"><span class="settings-kernel-name">Demo</span></span>
        <span class="status-row-actions">
          <button type="button" class="button-secondary settings-app-action" data-action="update-installed-app">${busy ? "Updating…" : "Update"}</button>
        </span>
      </div>
      <div class="status-row settings-kernel settings-kernel-management-row">
        <span class="settings-kernel-name">example.com</span>
        <button type="button" class="button-secondary settings-app-action" data-action="sign-out-site">${busy ? "Signing out…" : "Sign out"}</button>
      </div>
    </div></div></div></div></body></html>`

  const widths = () => page.evaluate(() => ({
    update: Math.round(document.querySelector('[data-action="update-installed-app"]')!.getBoundingClientRect().width),
    signOut: Math.round(document.querySelector('[data-action="sign-out-site"]')!.getBoundingClientRect().width),
  }))

  await page.setContent(html(false))
  const idle = await widths()
  await page.setContent(html(true))
  const active = await widths()

  assert.ok(idle.update < 200 && idle.signOut < 200, `buttons must shrink-wrap to content, not stretch to container: ${JSON.stringify(idle)}`)
  assert.deepEqual(active, idle, `Settings > Apps action widths must stay identical while busy: ${JSON.stringify({ idle, active })}`)
})

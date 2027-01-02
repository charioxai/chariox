// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { settingsAccountsStyles } from "./settings-accounts-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Settings Accounts Add and Join Approve buttons keep constant width across busy and retry states", async t => {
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
    const html = (addLabel: string, approveLabel: string) => `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${settingsAccountsStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div style="display:flex;flex-direction:column;gap:16px;width:360px">
        <form data-add-account class="app-popup-body">
          <footer class="dialog-actions">
            <button type="button" class="button-secondary">Cancel</button>
            <button type="submit" class="button-inverted">${addLabel}</button>
          </footer>
        </form>
        <div data-account-join class="app-popup-body">
          <ul class="settings-account-join-list">
            <li class="settings-account-join-line">
              <div class="settings-account-main">
                <span class="settings-account-text"><strong>me@example.com</strong><small>This account</small></span>
                <button type="button" class="button-secondary" data-action="approve-account">${approveLabel}</button>
              </div>
            </li>
          </ul>
        </div>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => ({
      addW: Math.round(document.querySelector('[data-add-account] button[type="submit"]')!.getBoundingClientRect().width),
      cancelX: Math.round(document.querySelector('[data-add-account] .button-secondary')!.getBoundingClientRect().x),
      approveW: Math.round(document.querySelector('[data-action="approve-account"]')!.getBoundingClientRect().width),
    }))

    await page.setContent(html("Add & sign in", "Approve"))
    const idle = await measure()
    await page.setContent(html("Adding…", "Getting a code…"))
    const busy = await measure()
    await page.setContent(html("Try again", "New code"))
    const retry = await measure()
    await page.close()

    assert.ok(idle.addW < 220 && idle.approveW < 220, `width=${width}: dialog buttons must shrink-wrap: ${JSON.stringify(idle)}`)
    assert.deepEqual(busy, idle, `width=${width}: busy labels must not resize buttons or shift Cancel: ${JSON.stringify({ idle, busy })}`)
    assert.deepEqual(retry, idle, `width=${width}: retry/waiting labels must not resize buttons or shift Cancel: ${JSON.stringify({ idle, retry })}`)
  }
})

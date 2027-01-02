// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { vaultStyles } from "./vault-styles.js"
import { terminalOsStyles } from "../styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Vault toolbar Lock and Unlock-at-start buttons keep constant width across idle and Sending states", async t => {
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
    const html = (unlockLabel: string, lockLabel: string) => `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${vaultStyles}</style></head><body>
      <div class="terminal-os"><div class="shell">
        <div class="vault-window-toolbar" data-has-unlock-at-start="true">
          <span class="vault-state"><strong>Unlocked</strong></span>
          <span class="vault-toolbar-spacer"></span>
          <button type="button" class="button-secondary" data-vault-unlock-at-start="off">${unlockLabel}</button>
          <button type="button" class="button-secondary" data-vault-lock>${lockLabel}</button>
        </div>
      </div></div></body></html>`

    const measure = () => page.evaluate(() => ({
      unlockW: Math.round(document.querySelector("[data-vault-unlock-at-start]")!.getBoundingClientRect().width),
      lockW: Math.round(document.querySelector("[data-vault-lock]")!.getBoundingClientRect().width),
      lockX: Math.round(document.querySelector("[data-vault-lock]")!.getBoundingClientRect().x),
    }))

    await page.setContent(html("Unlock at start", "Lock"))
    const offState = await measure()
    await page.setContent(html("Disable auto-unlock", "Lock"))
    const onState = await measure()
    await page.setContent(html("Sending…", "Sending…"))
    const sendingState = await measure()
    await page.close()

    assert.ok(offState.unlockW < 260 && offState.lockW < 180, `width=${width}: toolbar buttons must shrink-wrap: ${JSON.stringify(offState)}`)
    assert.deepEqual(onState, offState, `width=${width}: toggling auto-unlock must not resize or shift Lock: ${JSON.stringify({ offState, onState })}`)
    assert.deepEqual(sendingState, offState, `width=${width}: Sending state must not resize or shift toolbar buttons: ${JSON.stringify({ offState, sendingState })}`)
  }
})

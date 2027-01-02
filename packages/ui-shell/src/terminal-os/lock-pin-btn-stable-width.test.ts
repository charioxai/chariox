// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../styles/tokens.js"
import { lockSettingsStyles } from "./lock-settings.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Lock settings PIN submit button keeps constant width while saving", async t => {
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
    const html = (label: string, cls: string) => `<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${lockSettingsStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="app-popup"><div class="app-popup-body">
        <div class="dialog-actions">
          <button type="button" class="button-secondary" data-cancel>Cancel</button>
          <button type="submit" class="${cls}" data-action="lock-pin-submit">${label}</button>
        </div>
      </div></div></div></div></body></html>`

    const measure = () => page.evaluate(() => ({
      w: Math.round(document.querySelector('[data-action="lock-pin-submit"]')!.getBoundingClientRect().width),
      cancelX: Math.round(document.querySelector("[data-cancel]")!.getBoundingClientRect().x),
    }))

    await page.setContent(html("Remove PIN", "button-danger"))
    const remove = await measure()
    await page.setContent(html("Saving…", "button-danger"))
    const savingRemove = await measure()
    await page.setContent(html("Set PIN", "button-inverted"))
    const setPin = await measure()
    await page.setContent(html("Saving…", "button-inverted"))
    const savingSet = await measure()
    await page.close()

    assert.ok(remove.w < 200, `width=${width}: lock pin submit button must shrink-wrap: ${remove.w}`)
    assert.deepEqual(savingRemove, remove, `width=${width}: Remove PIN -> Saving must not resize or shift Cancel: ${JSON.stringify({ remove, savingRemove })}`)
    assert.deepEqual(savingSet, setPin, `width=${width}: Set PIN -> Saving must not resize or shift Cancel: ${JSON.stringify({ setPin, savingSet })}`)
  }
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { terminalOsStyles } from "./styles.js"
import { uninstallAppConfirmStyles } from "./uninstall-app-confirm-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("App uninstall confirmation Uninstall button keeps constant width while uninstalling", async t => {
  const executablePath = chromiumPath()
  if (!executablePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
    return t.skip("Chromium unavailable")
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  for (const width of [1200, 390]) {
    const phone = width <= 700
    const page = await browser.newPage({ viewport: { width, height: 800 }, reducedMotion: "reduce" })
    const html = (busy: boolean) => `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${uninstallAppConfirmStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="shell-overlay app-popup-layer uninstall-app-popup-layer">
        <div class="app-popup uninstall-app-popup short-sheet"${phone ? " data-phone-sheet" : ""}>
          <div class="app-popup-body">
            <div class="dialog-actions">
              <button type="button" class="button-secondary" data-action="cancel-uninstall-app">Cancel</button>
              <button type="button" class="button-danger" data-solid="true" data-action="confirm-uninstall-app">${busy ? "Uninstalling…" : "Uninstall"}</button>
            </div>
          </div>
        </div>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => Math.round(document.querySelector('[data-action="confirm-uninstall-app"]')!.getBoundingClientRect().width))

    await page.setContent(html(false))
    const idle = await measure()
    await page.setContent(html(true))
    const busy = await measure()
    await page.close()

    assert.ok(idle < 200, `width=${width}: uninstall confirm button must shrink-wrap: ${idle}`)
    assert.equal(busy, idle, `width=${width}: uninstall confirm button width must stay identical while uninstalling: ${idle} -> ${busy}`)
  }
})

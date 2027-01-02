// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { storeStyles } from "./store-styles.js"
import { terminalOsStyles } from "../styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Store Uninstall button keeps constant width while uninstalling", async t => {
  const executablePath = chromiumPath()
  if (!executablePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
    return t.skip("Chromium unavailable")
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  for (const width of [1200, 390]) {
    const compact = width <= 700
    const page = await browser.newPage({ viewport: { width, height: 800 }, reducedMotion: "reduce" })
    const html = (busy: boolean) => `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${storeStyles}</style></head><body>
      <div class="terminal-os"><div class="shell">
        <div class="store-window" data-compact="${compact}">
          <div class="store-detail-actions">
            <button type="button" class="button-inverted" data-store-action="open">Open</button>
            <button type="button" class="button-danger" data-store-action="uninstall">${busy ? "Uninstalling…" : "Uninstall"}</button>
          </div>
        </div>
      </div></div></body></html>`

    const measure = () => page.evaluate(() => Math.round(document.querySelector('[data-store-action="uninstall"]')!.getBoundingClientRect().width))

    await page.setContent(html(false))
    const idle = await measure()
    await page.setContent(html(true))
    const busy = await measure()
    await page.close()

    assert.ok(idle < 200, `width=${width}: store uninstall button must shrink-wrap: ${idle}`)
    assert.equal(busy, idle, `width=${width}: store uninstall button width must stay identical while uninstalling: ${idle} -> ${busy}`)
  }
})

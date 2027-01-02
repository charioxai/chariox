// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { environmentStyles } from "./environment-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Environment empty-state Draft/Stop button keeps constant width while drafting", async t => {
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
    const html = (drafting: boolean) => `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${environmentStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="env-design">
        <div class="env-empty" aria-label="No Environment">
          <span class="env-empty-line">${drafting ? "Drafting with agent" : "No Environment for demo yet."}</span>
          <button type="button" class="button-secondary">${drafting ? "Stop" : "Draft with agent"}</button>
        </div>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => Math.round(document.querySelector(".env-empty > .button-secondary")!.getBoundingClientRect().width))

    await page.setContent(html(false))
    const idle = await measure()
    await page.setContent(html(true))
    const busy = await measure()
    await page.close()

    assert.ok(idle < 240, `width=${width}: draft button must shrink-wrap: ${idle}`)
    assert.equal(busy, idle, `width=${width}: draft button width must stay identical while drafting: ${idle} -> ${busy}`)
  }
})

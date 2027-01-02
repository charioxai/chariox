// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../styles/tokens.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Model chooser mode buttons keep constant width, font-weight, and sibling x when selected", async t => {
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
    const html = (activeIndex: number) => `<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="model-chooser-mode-bar" style="width:280px">
        <span class="model-chooser-mode-label">Mode</span>
        <div class="model-chooser-mode-choices">
          <button type="button" class="model-chooser-mode-btn${activeIndex === 0 ? " selected" : ""}" data-m="0">Normal</button>
          <button type="button" class="model-chooser-mode-btn${activeIndex === 1 ? " selected" : ""}" data-m="1">Fast</button>
        </div>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => {
      const m0 = document.querySelector('[data-m="0"]')!
      const m1 = document.querySelector('[data-m="1"]')!
      return {
        m0W: Math.round(m0.getBoundingClientRect().width),
        m0Weight: getComputedStyle(m0).fontWeight,
        m1X: Math.round(m1.getBoundingClientRect().x),
      }
    })

    await page.setContent(html(0))
    const first = await measure()
    await page.setContent(html(1))
    const second = await measure()
    await page.close()

    assert.deepEqual(second, first, `width=${width}: switching model-chooser mode buttons must not shift width/weight/sibling: ${JSON.stringify({ first, second })}`)
  }
})

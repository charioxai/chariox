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

test("Agent option choice rows keep constant font-weight and label width when selected", async t => {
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
    const html = (selected: boolean) => `<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="provider-menu" style="width:280px">
        <button type="button" class="agent-option-choice${selected ? " selected" : ""}" data-choice>
          <span data-label>Claude Sonnet</span>
          <span class="model-chooser-service" data-meta>Personal</span>
        </button>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => {
      const choice = document.querySelector("[data-choice]")!
      const label = document.querySelector("[data-label]")!
      return {
        weight: getComputedStyle(choice).fontWeight,
        labelW: Math.round(label.getBoundingClientRect().width),
      }
    })

    await page.setContent(html(false))
    const unselected = await measure()
    await page.setContent(html(true))
    const selectedState = await measure()
    await page.close()

    assert.deepEqual(selectedState, unselected, `width=${width}: selecting .agent-option-choice must not change font-weight or label width: ${JSON.stringify({ unselected, selectedState })}`)
  }
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../styles/tokens.js"
import { terminalOsStyles } from "../styles.js"
import { assistantsStyles } from "./assistants-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Assistants row name and Default badge keep constant width and x when selected", async t => {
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
    const html = (selected: boolean) => `<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${assistantsStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="assistants-panel-list" style="width:320px">
        <button type="button" class="assistant-window-row${selected ? " selected" : ""}">
          <span class="assistant-window-row-body">
            <span class="assistant-window-row-top">
              <span class="assistant-window-row-name" data-name>Chariox Assistant</span>
              <span class="assistant-window-row-default" data-badge>Default</span>
            </span>
          </span>
        </button>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => ({
      nameW: Math.round(document.querySelector("[data-name]")!.getBoundingClientRect().width),
      badgeX: Math.round(document.querySelector("[data-badge]")!.getBoundingClientRect().x),
    }))

    await page.setContent(html(false))
    const unselected = await measure()
    await page.setContent(html(true))
    const selectedState = await measure()
    await page.close()

    assert.deepEqual(selectedState, unselected, `width=${width}: selecting an assistant row must not shift name width or Default badge x: ${JSON.stringify({ unselected, selectedState })}`)
  }
})

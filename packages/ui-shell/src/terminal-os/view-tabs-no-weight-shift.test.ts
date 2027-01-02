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

test("Shared .view-tab buttons keep constant width and sibling x across aria-selected changes", async t => {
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
      <div class="terminal-os"><div class="shell"><div class="view-tabs" role="tablist" style="width:360px">
        <button type="button" role="tab" class="view-tab" aria-selected="${activeIndex === 0}" data-tab="0">Machines</button>
        <button type="button" role="tab" class="view-tab" aria-selected="${activeIndex === 1}" data-tab="1">Processes</button>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => {
      const tab0 = document.querySelector('[data-tab="0"]')!
      const tab1 = document.querySelector('[data-tab="1"]')!
      return {
        tab0W: Math.round(tab0.getBoundingClientRect().width),
        tab0Weight: getComputedStyle(tab0).fontWeight,
        tab1X: Math.round(tab1.getBoundingClientRect().x),
      }
    })

    await page.setContent(html(0))
    const first = await measure()
    await page.setContent(html(1))
    const second = await measure()
    await page.close()

    assert.deepEqual(second, first, `width=${width}: switching .view-tab must not resize tabs or shift siblings: ${JSON.stringify({ first, second })}`)
  }
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../styles/tokens.js"
import { overviewStyles } from "./overview-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("ShortcutHelp key-binding button keeps constant width while capturing a new shortcut", async t => {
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
    const html = (capturing: boolean) => `<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${overviewStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="shortcut-sheet"><div class="shortcut-list">
        <div class="shortcut-row">
          <span>Command palette</span>
          <button type="button" class="key-binding" data-action="change-shortcut">${capturing ? "Press the new keys…" : "⌘K"}</button>
        </div>
      </div></div></div></div></body></html>`

    const measure = () => page.evaluate(() => Math.round(document.querySelector('[data-action="change-shortcut"]')!.getBoundingClientRect().width))

    await page.setContent(html(false))
    const idle = await measure()
    await page.setContent(html(true))
    const active = await measure()
    await page.close()

    assert.ok(idle < 240, `width=${width}: key-binding button must shrink-wrap: ${idle}`)
    assert.equal(active, idle, `width=${width}: key-binding button width must stay identical while capturing: ${idle} -> ${active}`)
  }
})

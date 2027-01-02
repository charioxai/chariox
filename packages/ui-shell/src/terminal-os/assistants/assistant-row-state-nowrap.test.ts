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

test("Assistants list row state badge stays single-line without wrapping on narrow panes", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${assistantsStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div style="width:180px">
        <div class="assistant-window-row" style="display:flex;align-items:center;gap:8px;min-width:0">
          <span style="min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">Long Assistant Name</span>
          <small class="assistant-window-row-state" data-state>2 waiting</small>
        </div>
      </div></div></div></body></html>`)

    const res = await page.evaluate(() => {
      const el = document.querySelector("[data-state]")!
      const s = getComputedStyle(el)
      return { ws: s.whiteSpace, h: Math.round(el.getBoundingClientRect().height) }
    })
    await page.close()

    assert.equal(res.ws, "nowrap", `width=${width}: .assistant-window-row-state must use white-space: nowrap`)
    assert.ok(res.h <= 24, `width=${width}: .assistant-window-row-state must stay single-line (got ${res.h}px)`)
  }
})

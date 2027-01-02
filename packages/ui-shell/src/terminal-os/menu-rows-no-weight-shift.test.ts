// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../styles/tokens.js"
import { notificationMenuStyles } from "./notification-menu-styles.js"
import { responsibleStyles } from "./responsible-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Responsible picker rows and visitor permission switches keep constant width when active", async t => {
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
    const html = (active: boolean) => `<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${responsibleStyles}${notificationMenuStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div style="display:flex;flex-direction:column;gap:12px;width:304px">
        <div class="workflow-responsible-menu">
          <button type="button" class="nav-row responsible-agent${active ? " active" : ""}">
            <span data-resp-name>Planner Agent</span><small>idle</small>
          </button>
        </div>
        <div role="group" class="visitor-permissions">
          <button type="button" role="switch" aria-checked="${active}" class="inner-list-row nav-row nav-row-compact">
            <span class="settings-kernel-name">Browser</span><small class="nav-row-count" data-perm-val>${active ? "On" : "Off"}</small>
          </button>
        </div>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => ({
      respW: Math.round(document.querySelector("[data-resp-name]")!.getBoundingClientRect().width),
      permW: Math.round(document.querySelector("[data-perm-val]")!.getBoundingClientRect().width),
    }))

    await page.setContent(html(false))
    const off = await measure()
    await page.setContent(html(true))
    const on = await measure()
    await page.close()

    assert.deepEqual(on, off, `width=${width}: activating menu rows/switches must not change label widths: ${JSON.stringify({ off, on })}`)
  }
})

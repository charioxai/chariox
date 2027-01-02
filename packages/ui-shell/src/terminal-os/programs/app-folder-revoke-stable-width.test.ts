// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { appViewStyles } from "./app-view-styles.js"
import { terminalOsStyles } from "../styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("App folder grant Revoke button keeps constant width while revoking", async t => {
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
    const html = (revoking: boolean) => `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${appViewStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="workspace-app-view">
        <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;width:360px">
          <span>/workspace</span>
          <button type="button" class="app-view-footer-btn variant-danger" data-folder-action="revoke"><span>${revoking ? "Revoking…" : "Revoke"}</span></button>
        </div>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => Math.round(document.querySelector('[data-folder-action="revoke"]')!.getBoundingClientRect().width))

    await page.setContent(html(false))
    const idle = await measure()
    await page.setContent(html(true))
    const busy = await measure()
    await page.close()

    assert.ok(idle < 200, `width=${width}: revoke button must shrink-wrap: ${idle}`)
    assert.equal(busy, idle, `width=${width}: revoke button width must stay identical while revoking: ${idle} -> ${busy}`)
  }
})

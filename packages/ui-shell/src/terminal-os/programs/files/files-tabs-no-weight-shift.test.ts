// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../../styles/tokens.js"
import { terminalOsStyles } from "../../styles.js"
import { fileViewerStyles } from "./file-viewer-styles.js"
import { filesStyles } from "./files-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Files switch and viewer tabs keep constant width and sibling x across active state changes", async t => {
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
    const html = (activeIndex: number) => `<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${filesStyles}${fileViewerStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div style="display:flex;flex-direction:column;gap:12px;width:360px">
        <div class="files-switch">
          <button type="button" class="window-tab${activeIndex === 0 ? " active" : ""}" data-sw="0">Columns</button>
          <button type="button" class="window-tab${activeIndex === 1 ? " active" : ""}" data-sw="1">List</button>
        </div>
        <div data-files-viewer>
          <div class="files-viewer-tabs">
            <button type="button" class="window-tab${activeIndex === 0 ? " active" : ""}" data-vw="0">Rendered</button>
            <button type="button" class="window-tab${activeIndex === 1 ? " active" : ""}" data-vw="1">Source</button>
          </div>
        </div>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => ({
      sw0W: Math.round(document.querySelector('[data-sw="0"]')!.getBoundingClientRect().width),
      sw1X: Math.round(document.querySelector('[data-sw="1"]')!.getBoundingClientRect().x),
      vw0W: Math.round(document.querySelector('[data-vw="0"]')!.getBoundingClientRect().width),
      vw1X: Math.round(document.querySelector('[data-vw="1"]')!.getBoundingClientRect().x),
    }))

    await page.setContent(html(0))
    const first = await measure()
    await page.setContent(html(1))
    const second = await measure()
    await page.close()

    assert.deepEqual(second, first, `width=${width}: switching Files tabs must not resize tabs or shift siblings: ${JSON.stringify({ first, second })}`)
  }
})

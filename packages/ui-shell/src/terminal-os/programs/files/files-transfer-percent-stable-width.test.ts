// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../../styles/tokens.js"
import { terminalOsStyles } from "../../styles.js"
import { filesStyles, phoneFilesStyles } from "./files-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Files transfer percent readout keeps constant width from 0% to 100%", async t => {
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
    const html = (pct: string) => `<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${filesStyles}${phoneFilesStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="files-toolbar" style="display:flex;align-items:center;gap:8px;width:360px">
        <button type="button" class="button-secondary files-toolbar-action" data-files-transfers-toggle data-files-transfers-running="">
          <span class="files-transfer-spinner"></span>
          <span class="files-transfers-percent" data-pct>${pct}</span>
        </button>
        <button type="button" class="button-secondary files-toolbar-action" data-neighbor>New</button>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => ({
      btnW: Math.round(document.querySelector("[data-files-transfers-toggle]")!.getBoundingClientRect().width),
      pctW: Math.round(document.querySelector("[data-pct]")!.getBoundingClientRect().width),
      neighborX: Math.round(document.querySelector("[data-neighbor]")!.getBoundingClientRect().x),
    }))

    await page.setContent(html("0%"))
    const p0 = await measure()
    await page.setContent(html("9%"))
    const p9 = await measure()
    await page.setContent(html("10%"))
    const p10 = await measure()
    await page.setContent(html("100%"))
    const p100 = await measure()
    await page.close()

    assert.ok(p0.btnW < 140, `width=${width}: transfer button must shrink-wrap: ${p0.btnW}`)
    assert.deepEqual(p9, p0, `width=${width}: 0% -> 9% must not shift toolbar: ${JSON.stringify({ p0, p9 })}`)
    assert.deepEqual(p10, p0, `width=${width}: 0% -> 10% must not shift toolbar: ${JSON.stringify({ p0, p10 })}`)
    assert.deepEqual(p100, p0, `width=${width}: 0% -> 100% must not shift toolbar: ${JSON.stringify({ p0, p100 })}`)
  }
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { slicesStyles } from "./slices-styles.js"
import { terminalOsStyles } from "../styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Place 42 Slices Start/Stop/Remove buttons keep constant width across idle and busy states", async t => {
  const executablePath = chromiumPath()
  if (!executablePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
    return t.skip("Chromium unavailable")
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 1200, height: 800 }, reducedMotion: "reduce" })

  const html = (stateLabel: string, removeLabel: string) => `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${slicesStyles}</style></head><body>
    <div class="terminal-os"><div class="shell"><div class="slices-window">
      <div class="slices-row-actions">
        <button type="button" class="slices-button" data-slice-action="stop">${stateLabel}</button>
        <button type="button" class="slices-button slices-button-danger" data-slice-action="remove">${removeLabel}</button>
      </div>
    </div></div></div></body></html>`

  const widths = () => page.evaluate(() => ({
    toggle: Math.round(document.querySelector('[data-slice-action="stop"]')!.getBoundingClientRect().width),
    remove: Math.round(document.querySelector('[data-slice-action="remove"]')!.getBoundingClientRect().width),
  }))

  await page.setContent(html("Stop", "Remove"))
  const idle = await widths()
  await page.setContent(html("Stopping…", "Removing…"))
  const stopping = await widths()
  await page.setContent(html("Starting…", "Remove"))
  const starting = await widths()

  assert.deepEqual(stopping, idle, `Slices button widths must stay identical while stopping/removing: ${JSON.stringify({ idle, stopping })}`)
  assert.deepEqual(starting, idle, `Slices button widths must stay identical while starting: ${JSON.stringify({ idle, starting })}`)
})

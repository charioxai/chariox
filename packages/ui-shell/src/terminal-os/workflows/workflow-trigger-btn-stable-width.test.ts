// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../styles/tokens.js"
import { terminalOsStyles } from "../styles.js"
import { workflowWorkbenchStyles } from "./workflow-workbench-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Workflow trigger Start/Stop, Pause/Resume, and Enable/Disable buttons keep constant width", async t => {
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
    const html = (active: boolean) => `<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${workflowWorkbenchStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div style="display:flex;flex-direction:column;gap:12px;width:360px">
        <article class="workflow-live-card" data-publication="pub-1"><div class="workflow-trigger-row" data-publication-controls="pub-1">
          <span><strong>HTTP</strong><small>/hook</small></span>
          <span>
            <button type="button" class="${active ? "button-secondary" : "button-inverted"} button-compact" data-pub-toggle>${active ? "Stop" : "Start"}</button>
            <button type="button" class="button-secondary button-compact" data-pub-disable>Disable</button>
          </span>
        </div></article>
        <article class="workflow-live-card"><div class="workflow-trigger-row">
          <span><strong>Every 60s</strong><small>Active</small></span>
          <span>
            <button type="button" class="button-secondary button-compact" data-sched-toggle>${active ? "Pause" : "Resume"}</button>
            <button type="button" class="button-danger button-compact" data-sched-remove>Remove</button>
          </span>
        </div></article>
        <article class="workflow-endpoint-record">
          <span>Every 60s</span>
          <div class="workflow-node-field-actions">
            <button type="button" class="button-secondary button-compact" data-ep-toggle>${active ? "Disable" : "Enable"}</button>
            <button type="button" class="button-danger button-compact" data-ep-del>Delete</button>
          </div>
        </article>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => ({
      pubW: Math.round(document.querySelector("[data-pub-toggle]")!.getBoundingClientRect().width),
      pubNeighborX: Math.round(document.querySelector("[data-pub-disable]")!.getBoundingClientRect().x),
      schedW: Math.round(document.querySelector("[data-sched-toggle]")!.getBoundingClientRect().width),
      schedNeighborX: Math.round(document.querySelector("[data-sched-remove]")!.getBoundingClientRect().x),
      epW: Math.round(document.querySelector("[data-ep-toggle]")!.getBoundingClientRect().width),
      epNeighborX: Math.round(document.querySelector("[data-ep-del]")!.getBoundingClientRect().x),
    }))

    await page.setContent(html(false))
    const off = await measure()
    await page.setContent(html(true))
    const on = await measure()
    await page.close()

    assert.ok(off.pubW < 180 && off.schedW < 180 && off.epW < 180, `width=${width}: trigger buttons must shrink-wrap: ${JSON.stringify(off)}`)
    assert.deepEqual(on, off, `width=${width}: workflow trigger buttons and neighbors must not shift: ${JSON.stringify({ off, on })}`)
  }
})

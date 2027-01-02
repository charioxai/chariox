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

test("Workflow command-bar and settings tabs keep constant width and sibling x across active state", async t => {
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
    const html = (activeIndex: number) => `<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${workflowWorkbenchStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div style="display:flex;flex-direction:column;gap:12px;width:360px">
        <div class="workflow-command-bar"><nav style="display:flex;gap:6px">
          <button type="button" class="${activeIndex === 0 ? "active" : ""}" data-cmd="0">Canvas</button>
          <button type="button" class="${activeIndex === 1 ? "active" : ""}" data-cmd="1">Runs</button>
        </nav></div>
        <nav class="workflow-settings-tabs" style="display:flex;gap:4px">
          <button type="button" class="${activeIndex === 0 ? "active" : ""}" data-set="0"><span>Configuration</span></button>
          <button type="button" class="${activeIndex === 1 ? "active" : ""}" data-set="1"><span>Workflow traces</span></button>
        </nav>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => {
      const cmd0 = document.querySelector('[data-cmd="0"]')!
      const cmd1 = document.querySelector('[data-cmd="1"]')!
      const set0 = document.querySelector('[data-set="0"]')!
      const set1 = document.querySelector('[data-set="1"]')!
      return {
        cmd0W: Math.round(cmd0.getBoundingClientRect().width),
        cmd0Weight: getComputedStyle(cmd0).fontWeight,
        cmd1X: Math.round(cmd1.getBoundingClientRect().x),
        set0W: Math.round(set0.getBoundingClientRect().width),
        set0Weight: getComputedStyle(set0).fontWeight,
        set1X: Math.round(set1.getBoundingClientRect().x),
      }
    })

    await page.setContent(html(0))
    const first = await measure()
    await page.setContent(html(1))
    const second = await measure()
    await page.close()

    assert.deepEqual(second, first, `width=${width}: switching workflow tabs must not resize tabs or shift siblings: ${JSON.stringify({ first, second })}`)
  }
})

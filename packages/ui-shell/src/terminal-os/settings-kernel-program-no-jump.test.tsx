// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { skillsStyles } from "./programs/skills-styles.js"
import { settingsWindowStyles } from "./settings-window-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Places 41 & 44 settings-kernel-program keeps steady height as Skills/Addresses content loads", async t => {
  const executablePath = chromiumPath()
  if (!executablePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
    return t.skip("Chromium unavailable")
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 1200, height: 800 }, reducedMotion: "reduce" })

  const html = (loaded: boolean) => `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${settingsWindowStyles}${skillsStyles}</style></head><body>
    <div class="terminal-os"><div class="settings-view" style="height:640px">
      <div class="settings-window settings-kernel-program settings-skills">
        <div class="settings-window-section">Skills</div>
        <div class="vault-design skills-design">
          <div class="view-tabs"><div class="skills-tablist"><button class="view-tab">Chariox</button></div></div>
          <div class="skills-page">${loaded ? '<div class="skills-row" style="height:56px">Loaded skill</div>' : ""}</div>
        </div>
      </div>
    </div></div></body></html>`

  const measure = () => page.evaluate(() => ({
    programH: Math.round(document.querySelector(".settings-kernel-program")!.getBoundingClientRect().height),
    designH: Math.round(document.querySelector(".skills-design")!.getBoundingClientRect().height),
  }))

  await page.setContent(html(false))
  const before = await measure()
  await page.setContent(html(true))
  const after = await measure()

  assert.deepEqual(after, before, "settings-kernel-program and skills-design must not resize when content loads")
})

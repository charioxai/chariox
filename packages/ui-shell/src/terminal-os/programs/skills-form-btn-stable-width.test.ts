// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../styles/tokens.js"
import { terminalOsStyles } from "../styles.js"
import { skillsStyles } from "./skills-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Skills repository import submit button keeps constant width between Find skills and Review install", async t => {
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
    const html = (listed: boolean) => `<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${skillsStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="skills-design" style="width:360px">
        <form class="skills-form">
          <span class="skills-form-actions">
            <button type="submit" class="button-inverted">${listed ? "Review install" : "Find skills"}</button>
          </span>
        </form>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => Math.round(document.querySelector('.skills-form-actions > button[type="submit"]')!.getBoundingClientRect().width))

    await page.setContent(html(false))
    const find = await measure()
    await page.setContent(html(true))
    const review = await measure()
    await page.close()

    assert.ok(find < 220, `width=${width}: skills submit button must shrink-wrap: ${find}`)
    assert.equal(review, find, `width=${width}: skills submit button width must stay identical across Find skills / Review install: ${find} -> ${review}`)
  }
})

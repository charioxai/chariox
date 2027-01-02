// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../../styles/tokens.js"
import { terminalOsStyles } from "../../styles.js"
import { contactsProgramStyles } from "./contacts-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Contacts phone sublines and contact count footer use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${contactsProgramStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="contacts-window"><div class="contacts-root">
        <div class="contacts-row"><div class="contacts-row-body"><span class="contacts-row-name">Ada Lovelace</span><span class="contacts-row-sub" data-sub>+1 (555) 012-3456</span></div></div>
        <div class="contacts-count-footer" data-contacts-count>42 Contacts</div>
      </div></div></div></div></body></html>`)

    const res = await page.evaluate(() => ({
      sub: getComputedStyle(document.querySelector("[data-sub]")!).fontVariantNumeric,
      count: getComputedStyle(document.querySelector("[data-contacts-count]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.sub, "tabular-nums", `width=${width}: .contacts-row-sub must use tabular-nums`)
    assert.equal(res.count, "tabular-nums", `width=${width}: .contacts-count-footer must use tabular-nums`)
  }
})

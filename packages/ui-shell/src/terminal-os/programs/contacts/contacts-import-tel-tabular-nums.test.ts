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

test("Contacts phone editor input and import count badges use tabular numerals", async t => {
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
        <div class="contacts-editor-pair"><input type="tel" class="contacts-field-input" value="+1 555 012 3456" data-tel /></div>
        <div class="contacts-import-summary"><span class="contacts-import-badge" data-action="create" data-badge>12 new</span></div>
      </div></div></div></div></body></html>`)

    const res = await page.evaluate(() => ({
      tel: getComputedStyle(document.querySelector("[data-tel]")!).fontVariantNumeric,
      badge: getComputedStyle(document.querySelector("[data-badge]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.tel, "tabular-nums", `width=${width}: .contacts-field-input[type="tel"] must use tabular-nums`)
    assert.equal(res.badge, "tabular-nums", `width=${width}: .contacts-import-badge must use tabular-nums`)
  }
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../../styles/tokens.js"
import { terminalOsStyles } from "../../styles.js"
import { messagesProgramStyles } from "./messages-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Messages scroll timestamps and contact picker phone rows use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${messagesProgramStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="messages-window">
        <div class="messages-scroll"><time data-divider>Jan 2, 18:05</time></div>
        <div class="messages-contact-list"><button type="button" class="messages-contact-item" data-contact><span>Ada</span><span>+1 555 012 3456</span></button></div>
      </div></div></div></body></html>`)

    const res = await page.evaluate(() => ({
      divider: getComputedStyle(document.querySelector("[data-divider]")!).fontVariantNumeric,
      contact: getComputedStyle(document.querySelector("[data-contact]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.divider, "tabular-nums", `width=${width}: .messages-scroll > time must use tabular-nums`)
    assert.equal(res.contact, "tabular-nums", `width=${width}: .messages-contact-item must use tabular-nums`)
  }
})

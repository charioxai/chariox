// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { phoneShellStyles } from "../../phone-shell-styles.js"
import { terminalOsStyles } from "../../styles.js"
import { contactsProgramStyles } from "./contacts-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Place 16 phone Contacts search bar keeps steady height when the Clear button appears on typing", async t => {
  const executablePath = chromiumPath()
  if (!executablePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
    return t.skip("Chromium unavailable")
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, hasTouch: true, reducedMotion: "reduce" })

  const html = (withClear: boolean) => `<!doctype html><html data-theme="light"><head><meta name="viewport" content="width=device-width,initial-scale=1"><style>${terminalOsStyles}${phoneShellStyles}${contactsProgramStyles}</style></head><body>
    <div class="terminal-os"><div class="contacts-window">
      <div class="contacts-search-bar" data-contacts-search-bar>
        <div class="contacts-search-field">
          <input type="search" class="contacts-search-input" value="${withClear ? "a" : ""}" />
          ${withClear ? '<button type="button" class="contacts-search-clear" aria-label="Clear search">x</button>' : ""}
        </div>
        <button type="button" class="contacts-pill-btn">Cancel</button>
      </div>
      <div class="contacts-list-wrap">List</div>
    </div></div></body></html>`

  const measure = () => page.evaluate(() => ({
    barH: Math.round(document.querySelector(".contacts-search-bar")!.getBoundingClientRect().height),
    fieldH: Math.round(document.querySelector(".contacts-search-field")!.getBoundingClientRect().height),
    listY: Math.round(document.querySelector(".contacts-list-wrap")!.getBoundingClientRect().y),
  }))

  await page.setContent(html(false))
  const empty = await measure()
  await page.setContent(html(true))
  const typed = await measure()

  assert.deepEqual(typed, empty, "typing in Contacts search on phone must not grow search field or shift list down")
})

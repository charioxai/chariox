// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../styles/tokens.js"
import { terminalOsStyles } from "../styles.js"
import { contactsProgramStyles } from "./contacts/contacts-styles.js"
import { storeStyles } from "./store-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Store verified badge and Contacts import count badges stay single-line on narrow viewports", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${storeStyles}${contactsProgramStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div style="width:90px">
        <div class="store-window"><span class="store-verified-badge" data-verified>Verified publisher</span></div>
        <div class="contacts-window"><div class="contacts-root"><div class="contacts-import-summary"><span class="contacts-import-badge" data-import>12 new contacts</span></div></div></div>
      </div></div></div></body></html>`)

    const res = await page.evaluate(() => {
      const v = document.querySelector("[data-verified]")!
      const c = document.querySelector("[data-import]")!
      return {
        vWs: getComputedStyle(v).whiteSpace,
        vH: Math.round(v.getBoundingClientRect().height),
        cWs: getComputedStyle(c).whiteSpace,
        cH: Math.round(c.getBoundingClientRect().height),
      }
    })
    await page.close()

    assert.equal(res.vWs, "nowrap", `width=${width}: .store-verified-badge must use white-space: nowrap`)
    assert.ok(res.vH <= 28, `width=${width}: .store-verified-badge must stay single-line (got ${res.vH}px)`)
    assert.equal(res.cWs, "nowrap", `width=${width}: .contacts-import-badge must use white-space: nowrap`)
    assert.ok(res.cH <= 32, `width=${width}: .contacts-import-badge must stay single-line (got ${res.cH}px)`)
  }
})

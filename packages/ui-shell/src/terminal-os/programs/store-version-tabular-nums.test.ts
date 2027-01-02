// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { tokenStyles } from "../../styles/tokens.js"
import { terminalOsStyles } from "../styles.js"
import { storeStyles } from "./store-styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Store card versions and detail publisher metadata use tabular numerals", async t => {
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
    await page.setContent(`<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${storeStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="store-window">
        <small class="store-card-sub" data-card-sub>Tools · v1.4.2</small>
        <small class="store-detail-publisher" data-detail-pub><span>Chariox</span><span>· v1.4.2</span><span>· 4.2 MB</span></small>
      </div></div></div></body></html>`)

    const res = await page.evaluate(() => ({
      cardSub: getComputedStyle(document.querySelector("[data-card-sub]")!).fontVariantNumeric,
      detailPub: getComputedStyle(document.querySelector("[data-detail-pub]")!).fontVariantNumeric,
    }))
    await page.close()

    assert.equal(res.cardSub, "tabular-nums", `width=${width}: .store-card-sub must use tabular-nums`)
    assert.equal(res.detailPub, "tabular-nums", `width=${width}: .store-detail-publisher must use tabular-nums`)
  }
})

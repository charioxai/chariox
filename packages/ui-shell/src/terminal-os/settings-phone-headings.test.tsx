// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1600 / DESIGN_SPEC.md line 26 (phoneTypeScale):
// Every Settings page main heading on phone reads at titleLarge (24 px) regardless of whether the page uses
// h2.settings-window-title or h3.settings-window-section, while subsection headings stay at text (16 px).
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test, { type TestContext } from "node:test"
import { themeById, tokenDeclarations, themeDeclarations } from "@chariox/terminal-os-model"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneTypeScale, phoneTypeStyles } from "./phone-type-styles.js"
import { settingsWindowStyles } from "./settings-window-styles.js"
import { terminalOsStyles } from "./styles.js"

const requireBrowser = process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true"
const chromePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
  .find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))

async function chrome(t: TestContext) {
  if (!chromePath) {
    if (requireBrowser) assert.fail("Chrome/Chromium binary is required when REQUIRE_BROWSER_TESTS=1 or CI=true")
    t.skip("no Chrome binary found")
    return null
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  return browser
}

test("row 1600: phone Settings page titles share phoneTypeScale.titleLarge while subsection headings stay at text size", () => {
  assert.match(
    phoneTypeStyles,
    /\.settings-window:not\(\.customize-page\)\s*>\s*h3\.settings-window-section:first-of-type/,
    "phoneTypeStyles must scale Settings h3 page headings to titleLarge",
  )
  assert.match(
    phoneTypeStyles,
    /\.customize-page\s*>\s*\.customize-title\s*>\s*h3\.settings-window-section/,
    "phoneTypeStyles must scale Customize page title to titleLarge",
  )
})

test("row 1600 (real Chrome 390px): every Settings page title computes to 24px titleLarge and subsection headings compute to 16px", async t => {
  const browser = await chrome(t)
  if (!browser) return

  const theme = themeById("original")
  const decls = themeDeclarations(theme).map(([k, v]) => `--${k}: ${v};`).join(" ")
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } })
  try {
    await page.setContent(`<!doctype html><html data-theme="${theme.base}"><head><style>
      :root { ${tokenDeclarations()} ${decls} }
      ${terminalOsStyles}
      ${settingsWindowStyles}
      ${phoneShellStyles}
    </style></head><body>
      <div class="terminal-os" data-look="${theme.id}">
        <div class="shell variant-a">
          <div class="settings-window"><h2 class="settings-window-title" id="h-wifi">Wi-Fi</h2></div>
          <div class="settings-window"><h3 class="settings-window-section" id="h-machines">Machines</h3><div class="settings-window-section" id="sub-div">Connected</div></div>
          <div class="settings-window">
            <h3 class="settings-window-section" id="h-appearance">Appearance</h3>
            <h3 class="settings-window-section" id="sub-layout">Layout on phones</h3>
          </div>
          <div class="settings-window customize-page">
            <div class="customize-title"><h3 class="settings-window-section" id="h-customize">Customize</h3></div>
            <h3 class="settings-window-section" id="sub-group">Surfaces</h3>
          </div>
        </div>
      </div>
    </body></html>`)

    const sizes = await page.evaluate(() => {
      const fs = (id: string) => parseFloat(getComputedStyle(document.getElementById(id)!).fontSize)
      return {
        wifi: fs("h-wifi"),
        machines: fs("h-machines"),
        appearance: fs("h-appearance"),
        customize: fs("h-customize"),
        subDiv: fs("sub-div"),
        subLayout: fs("sub-layout"),
        subGroup: fs("sub-group"),
      }
    })
    const expectedTitle = parseFloat(phoneTypeScale.titleLarge)
    const expectedText = parseFloat(phoneTypeScale.text)
    assert.equal(sizes.wifi, expectedTitle, "Wi-Fi h2 title must be 24px")
    assert.equal(sizes.machines, expectedTitle, "Machines h3 page title must match 24px")
    assert.equal(sizes.appearance, expectedTitle, "Appearance h3 page title must match 24px")
    assert.equal(sizes.customize, expectedTitle, "Customize page title must match 24px")
    assert.equal(sizes.subDiv, expectedText, "div subsection heading stays 16px")
    assert.equal(sizes.subLayout, expectedText, "second h3 subsection heading stays 16px")
    assert.equal(sizes.subGroup, expectedText, "Customize group h3 heading stays 16px")
  } finally {
    await page.close()
  }
})

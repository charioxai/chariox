// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1600: .room-footer-settings gets a 44x44 px finger hit target on phone without growing or moving the compact footer bar.
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test, { type TestContext } from "node:test"
import { themeById, tokenDeclarations, themeDeclarations } from "@chariox/terminal-os-model"
import { paneStripStyles } from "./pane-strip-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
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

test("row 1600 (real Chrome 390px): .room-footer-settings hits across a 44x44 px finger target while footer height stays unchanged", async t => {
  const browser = await chrome(t)
  if (!browser) return

  const theme = themeById("original")
  const decls = themeDeclarations(theme).map(([k, v]) => `--${k}: ${v};`).join(" ")
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } })
  try {
    await page.setContent(`<!doctype html><html data-theme="${theme.base}"><head><style>
      :root { ${tokenDeclarations()} ${decls} }
      ${terminalOsStyles}
      ${prototypeStyles}
      ${paneStripStyles}
      ${phoneShellStyles}
    </style></head><body style="margin:0">
      <div class="terminal-os" data-look="${theme.id}">
        <div class="shell variant-a" style="position:relative;width:390px;height:600px;display:flex;flex-direction:column;justify-content:center;">
          <footer class="app-kernel-footer room-window-footer" id="footer">
            <div class="room-footer-context"><span class="room-footer-field"><span class="room-footer-value">studio</span></span></div>
            <button type="button" class="pane-action room-footer-overview" id="overview" aria-label="Overview">⊞</button>
            <button type="button" class="pane-action room-footer-settings" id="gear" aria-label="Room settings">⚙</button>
          </footer>
        </div>
      </div>
    </body></html>`)

    const result = await page.evaluate(() => {
      const footer = document.getElementById("footer")!
      const overview = document.getElementById("overview")!
      const gear = document.getElementById("gear")!
      const footerRect = footer.getBoundingClientRect()
      const overviewRect = overview.getBoundingClientRect()
      const gearRect = gear.getBoundingClientRect()
      const cx = gearRect.left + gearRect.width / 2
      const cy = gearRect.top + gearRect.height / 2
      // Probe 44x44 box anchored flush with the right edge of the footer (x: right-43..right-1, y: cy-21..cy+21)
      const hitAt = (x: number, y: number) => document.elementFromPoint(x, y) === gear
      return {
        footerHeight: Math.round(footerRect.height),
        gearWidth: Math.round(gearRect.width),
        gearHeight: Math.round(gearRect.height),
        hitCenter: hitAt(cx, cy),
        hitTop: hitAt(cx, cy - 20),
        hitBottom: hitAt(cx, cy + 20),
        hitLeft: hitAt(footerRect.right - 42, cy),
        hitRight: hitAt(footerRect.right - 2, cy),
        overviewRightEdgeHitsOverview: document.elementFromPoint(overviewRect.right - 1, cy) === overview,
        overviewCenterHitsOverview: document.elementFromPoint(overviewRect.left + overviewRect.width / 2, cy) === overview,
      }
    })
    assert.ok(result.footerHeight <= 36, `footer bar must stay compact, got ${result.footerHeight}px`)
    assert.equal(result.gearWidth, 26, "visual button width stays 26px")
    assert.equal(result.gearHeight, 26, "visual button height stays 26px")
    assert.equal(result.hitCenter, true, "center hits gear")
    assert.equal(result.hitTop, true, "20px above center (44px vertical span) hits gear")
    assert.equal(result.hitBottom, true, "20px below center (44px vertical span) hits gear")
    assert.equal(result.hitLeft, true, "42px from right edge (44px horizontal span) hits gear")
    assert.equal(result.hitRight, true, "2px from right edge hits gear")
    assert.equal(result.overviewRightEdgeHitsOverview, true, "overview right edge stays clickable and is not overlapped by gear ::after")
    assert.equal(result.overviewCenterHitsOverview, true, "overview center hits overview")
  } finally {
    await page.close()
  }
})

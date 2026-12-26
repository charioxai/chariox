// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2476: verify computed phone Room pane corner-mask radii and corner-shape in real Chromium across all 10 built-in themes.
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { chromium } from "playwright-core"
import { terminalOsStyles } from "@chariox/ui-shell/terminal-os/styles"
import { phoneShellStyles } from "@chariox/ui-shell/terminal-os/phone-shell-styles"

const BUILT_IN_LOOKS = [
  "opal-dark",
  "opal-light",
  "original",
  "neutral",
  "catppuccin-latte",
  "catppuccin-mocha",
  "tokyonight",
  "gruvbox",
  "nord",
  "dracula",
]

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(
  path => path && existsSync(path),
)

test("row 2476: computed phone Room pane and .agent-head corners stay valid across all 10 built-in themes", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) {
    t.skip("No local browser installed")
    return
  }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } })

  for (const look of BUILT_IN_LOOKS) {
    await page.setContent(`<!doctype html>
      <style>${terminalOsStyles}\n${phoneShellStyles}</style>
      <div class="terminal-os" data-look="${look}">
        <div class="shell variant-a">
          <div class="window-frame focused">
            <div class="room-workspace">
              <div class="room-strip strip-single">
                <div class="strip-pane">
                  <section class="agent-pane pane-active">
                    <header class="agent-head"><strong>agent</strong></header>
                    <div class="agent-terminal ap"></div>
                  </section>
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>`)

    const got = await page.evaluate(() => {
      const pane = document.querySelector(".agent-pane")
      const head = document.querySelector(".agent-head")
      if (!pane || !head) throw new Error("missing pane or head")
      const sp = getComputedStyle(pane)
      const sa = getComputedStyle(pane, "::after")
      const sh = getComputedStyle(head)
      return {
        pane: {
          borderRadius: sp.borderRadius,
          cornerShape: sp.getPropertyValue("corner-shape"),
          boxShadow: sp.boxShadow,
        },
        after: {
          tl: sa.borderTopLeftRadius,
          tr: sa.borderTopRightRadius,
          bl: sa.borderBottomLeftRadius,
          br: sa.borderBottomRightRadius,
          cornerShape: sa.getPropertyValue("corner-shape"),
          boxShadow: sa.boxShadow,
        },
        head: {
          tl: sh.borderTopLeftRadius,
          tr: sh.borderTopRightRadius,
          bl: sh.borderBottomLeftRadius,
          br: sh.borderBottomRightRadius,
          cornerShape: sh.getPropertyValue("corner-shape"),
        },
      }
    })

    assert.equal(got.pane.borderRadius, "0px", `${look}: scrolling .agent-pane must not clip with border-radius`)
    assert.equal(got.pane.boxShadow, "none", `${look}: scrolling .agent-pane must not cast a square outer shadow`)
    assert.notEqual(got.after.tl, "0px", `${look}: ::after must keep theme top-left radius`)
    assert.notEqual(got.after.tr, "0px", `${look}: ::after must keep theme top-right radius`)
    assert.match(got.after.boxShadow, /0px 0px 0px 36px/, `${look}: ::after must paint 36px --body-glass spandrel shadow`)
    assert.equal(got.head.tl, got.after.tl, `${look}: .agent-head top-left radius must equal ::after (got ${got.head.tl} vs ${got.after.tl})`)
    assert.equal(got.head.tr, got.after.tr, `${look}: .agent-head top-right radius must equal ::after (got ${got.head.tr} vs ${got.after.tr})`)
    assert.equal(got.head.bl, "0px", `${look}: .agent-head bottom-left radius must be 0px`)
    assert.equal(got.head.br, "0px", `${look}: .agent-head bottom-right radius must be 0px`)
    assert.equal(got.head.cornerShape, got.after.cornerShape, `${look}: .agent-head corner-shape must match ::after`)
  }

  // Verify .strip-over clears ::after border even on focused/single active panes, and desktop stays untouched.
  await page.setContent(`<!doctype html>
    <style>${terminalOsStyles}\n${phoneShellStyles}</style>
    <div class="terminal-os" data-look="dracula">
      <div class="shell variant-a">
        <div class="window-frame">
          <div class="room-workspace">
            <div class="room-strip strip-single strip-over">
              <div class="strip-pane">
                <section class="agent-pane pane-active"><header class="agent-head"><strong>agent</strong></header></section>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>`)
  const stripOverColor = await page.evaluate(() => getComputedStyle(document.querySelector(".agent-pane"), "::after").borderTopColor)
  assert.equal(stripOverColor, "rgba(0, 0, 0, 0)", "strip-over must clear ::after border color even on active unfocused single panes")

  await page.setViewportSize({ width: 1000, height: 800 })
  const desktopPaneRadius = await page.evaluate(() => getComputedStyle(document.querySelector(".agent-pane")).borderTopLeftRadius)
  assert.equal(desktopPaneRadius, "31px 16px", "desktop viewport must keep direct .agent-pane border-radius untouched")
})

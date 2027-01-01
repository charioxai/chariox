// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { stylesheet } from "../styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { terminalOsStyles } from "./styles.js"
import { buttonStyles } from "./button-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { uninstallAppConfirmStyles } from "./uninstall-app-confirm-styles.js"

const chromePath = [process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"].find(path => path && existsSync(path))
const css = [stylesheet, prototypeStyles, terminalOsStyles, buttonStyles, phoneShellStyles, phoneWorkSheetStyles, uninstallAppConfirmStyles].join("\n")

test("UninstallAppConfirm checkbox row and actions meet >=44px phone touch targets while leaving 1440px unchanged", { skip: chromePath ? false : "No local browser installed" }, async t => {
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const html = (compact: boolean) => `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
    <style>${css} body { margin: 0; }</style>
    <div class="terminal-os" data-compact="${compact ? "true" : "false"}">
      <div class="shell variant-a">
        <div class="shell-overlay app-popup-layer uninstall-app-popup-layer" style="position:fixed;inset:0;display:grid;place-items:center;">
          <section class="app-popup uninstall-app-popup short-sheet" role="dialog" ${compact ? 'data-phone-sheet="true"' : ""}>
            <div class="app-popup-body">
              <p class="uninstall-app-title">Uninstall Calendar?</p>
              <label class="uninstall-app-checkbox" data-test-check><input type="checkbox" /><span>Also delete saved app data</span></label>
              <div class="dialog-actions">
                <button type="button" class="button-secondary" data-test-cancel>Cancel</button>
                <button type="button" class="button-danger" data-solid="true" data-test-ok>Uninstall</button>
              </div>
            </div>
          </section>
        </div>
      </div>
    </div>`

  const page = await browser.newPage({ viewport: { width: 390, height: 844 } })
  for (const width of [390, 320]) {
    await page.setViewportSize({ width, height: 844 })
    await page.setContent(html(true))
    const m = await page.evaluate(() => ({
      check: document.querySelector("[data-test-check]")!.getBoundingClientRect(),
      cancel: document.querySelector("[data-test-cancel]")!.getBoundingClientRect(),
      ok: document.querySelector("[data-test-ok]")!.getBoundingClientRect(),
      vw: window.innerWidth,
    }))
    assert.ok(m.check.height >= 44, `${width}px: .uninstall-app-checkbox height >= 44px (got ${m.check.height})`)
    assert.ok(m.cancel.height >= 44 && m.ok.height >= 44, `${width}px: action buttons >= 44px (got ${m.cancel.height}, ${m.ok.height})`)
    assert.ok(m.check.right <= m.vw + 1, `${width}px: checkbox row stays inside viewport`)
  }

  await page.setViewportSize({ width: 1440, height: 900 })
  await page.setContent(html(false))
  const wideH = await page.evaluate(() => document.querySelector("[data-test-check]")!.getBoundingClientRect().height)
  assert.ok(wideH < 44, `1440px keeps compact desktop checkbox row height (got ${wideH})`)
  await page.close()
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { stylesheet } from "../styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { terminalOsStyles } from "./styles.js"
import { buttonStyles } from "./button-styles.js"
import { materialStyles } from "./material-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { overviewStyles } from "./overview-styles.js"

const chromePath = [process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"].find(path => path && existsSync(path))
const css = [stylesheet, prototypeStyles, terminalOsStyles, buttonStyles, materialStyles, phoneShellStyles, overviewStyles].join("\n")

test("ShortcutHelp and DeskOverview delete confirmation keep >=44px phone targets without overflow while leaving 1440px unchanged", { skip: chromePath ? false : "No local browser installed" }, async t => {
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const shortcutsHtml = (compact: boolean) => `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
    <style>${css} body { margin: 0; }</style>
    <div class="terminal-os" data-compact="${compact ? "true" : "false"}">
      <div class="shell variant-a">
        <div class="window-list-overlay" style="position:fixed;inset:0;display:grid;place-items:center;">
          <section class="shortcut-sheet" ${compact ? 'data-phone-sheet="true"' : ""}>
            <header><h2>Keyboard shortcuts</h2><button type="button" data-test-close aria-label="Close">×</button></header>
            <div class="command-search"><input type="search" data-test-search placeholder="Search shortcuts" /></div>
            <div class="shortcut-list">
              <div class="shortcut-row"><span>Open or collapse the carried agent</span><button type="button" class="key-binding">Alt + Shift + O</button></div>
              <div class="shortcut-row"><span>Previous agent in Room</span><button type="button" class="key-binding">Alt + Shift + ,</button></div>
              <div class="shortcut-row"><span>Next window in Desk</span><button type="button" class="key-binding">Ctrl + 9</button></div>
            </div>
            <p class="shortcut-help">Click a shortcut to rebind it.</p>
          </section>
        </div>
      </div>
    </div>`

  const deskHtml = (compact: boolean) => `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
    <style>${css} body { margin: 0; }</style>
    <div class="terminal-os" data-compact="${compact ? "true" : "false"}">
      <div class="shell variant-a">
        <div class="window-list-overlay" style="position:fixed;inset:0;display:grid;place-items:center;">
          <section class="overview-sheet" ${compact ? 'data-phone-sheet="true"' : ""}>
            <header><h2>Desks</h2><button type="button" data-test-close aria-label="Close">×</button></header>
            <div class="overview-grid">
              <div class="window-card desk-card" data-test-card>
                <div class="window-card-preview"></div>
                <span class="desk-card-footer"><strong>Desk 2</strong><button type="button" class="desk-delete-button">×</button></span>
                <div class="desk-delete-confirmation" role="alertdialog" data-test-confirm>
                  <span><strong>Delete Desk 2?</strong><small>2 open windows will also close.</small></span>
                  <span class="dialog-actions">
                    <button type="button" class="button-secondary" data-test-cancel>Cancel</button>
                    <button type="button" class="button-danger" data-solid="true" data-test-delete>Delete</button>
                  </span>
                </div>
              </div>
              <div class="window-card desk-card"><div class="window-card-preview"></div><span class="desk-card-footer"><strong>Desk 1</strong></span></div>
            </div>
          </section>
        </div>
      </div>
    </div>`

  const page = await browser.newPage({ viewport: { width: 390, height: 844 } })
  for (const width of [390, 320]) {
    await page.setViewportSize({ width, height: 844 })
    await page.setContent(shortcutsHtml(true))
    const m = await page.evaluate(() => {
      const close = document.querySelector<HTMLElement>("[data-test-close]")!.getBoundingClientRect()
      const search = document.querySelector<HTMLElement>("[data-test-search]")!.getBoundingClientRect()
      const keys = [...document.querySelectorAll<HTMLElement>(".shortcut-row .key-binding")].map(el => ({
        ...el.getBoundingClientRect().toJSON(),
        lineCount: el.getClientRects().length,
        whiteSpace: getComputedStyle(el).whiteSpace,
      }))
      const minGap = Math.min(...keys.slice(1).map((r, i) => r.top - keys[i].bottom))
      return { close, search, keys, minGap, vw: window.innerWidth }
    })
    assert.ok(m.close.width >= 44 && m.close.height >= 44, `${width}px: Close button >= 44x44 (got ${m.close.width}x${m.close.height})`)
    assert.ok(m.search.height >= 44, `${width}px: Search input height >= 44px (got ${m.search.height})`)
    for (const k of m.keys) {
      assert.ok(k.height >= 44, `${width}px: .key-binding height >= 44px (got ${k.height})`)
      assert.ok(k.right <= m.vw + 1, `${width}px: .key-binding stays inside viewport (${k.right} <= ${m.vw})`)
      assert.equal(k.whiteSpace, "nowrap", `${width}px: .key-binding stays single-line`)
    }
    assert.ok(m.minGap >= 10, `${width}px: consecutive .key-binding pills need >= 10px breathing gap (got ${m.minGap})`)

    await page.setContent(deskHtml(true))
    const d = await page.evaluate(() => {
      const close = document.querySelector<HTMLElement>("[data-test-close]")!.getBoundingClientRect()
      const card = document.querySelector<HTMLElement>("[data-test-card]")!.getBoundingClientRect()
      const confirm = document.querySelector<HTMLElement>("[data-test-confirm]")!.getBoundingClientRect()
      const cancel = document.querySelector<HTMLElement>("[data-test-cancel]")!
      const del = document.querySelector<HTMLElement>("[data-test-delete]")!
      return {
        close,
        card,
        confirm,
        cancel: { ...cancel.getBoundingClientRect().toJSON(), overflow: cancel.scrollWidth - cancel.clientWidth },
        del: { ...del.getBoundingClientRect().toJSON(), overflow: del.scrollWidth - del.clientWidth },
      }
    })
    assert.ok(d.close.width >= 44 && d.close.height >= 44, `${width}px: Overview close button >= 44x44`)
    assert.ok(d.cancel.height >= 44 && d.del.height >= 44, `${width}px: Desk delete actions >= 44px (got ${d.cancel.height}, ${d.del.height})`)
    assert.ok(d.confirm.top >= d.card.top - 1 && d.confirm.right <= d.card.right + 1, `${width}px: Desk delete confirmation stays inside card`)
    assert.ok(d.del.right <= d.confirm.right + 1 && d.cancel.overflow <= 1 && d.del.overflow <= 1, `${width}px: Cancel/Delete buttons fit inside card without clipping`)
  }

  await page.setViewportSize({ width: 1440, height: 900 })
  await page.setContent(shortcutsHtml(false))
  const wide = await page.evaluate(() => ({
    btnH: document.querySelector<HTMLElement>(".shortcut-row .key-binding")!.getBoundingClientRect().height,
  }))
  assert.ok(wide.btnH <= 34, `1440px keeps compact desktop .key-binding height (got ${wide.btnH})`)
  await page.setContent(deskHtml(false))
  const wideDesk = await page.evaluate(() => ({
    dir: getComputedStyle(document.querySelector<HTMLElement>("[data-test-confirm]")!).flexDirection,
    cancelH: document.querySelector<HTMLElement>("[data-test-cancel]")!.getBoundingClientRect().height,
  }))
  assert.equal(wideDesk.dir, "row", "1440px keeps horizontal Desk delete confirmation")
  assert.ok(wideDesk.cancelH < 44, `1440px keeps compact Desk delete button height (got ${wideDesk.cancelH})`)
  await page.close()
})

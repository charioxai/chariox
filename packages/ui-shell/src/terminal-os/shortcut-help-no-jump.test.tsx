// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { defaultShortcutBindings, type ShortcutAction } from "@chariox/terminal-os-model"
import { overviewStyles } from "./overview-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneTypeStyles } from "./phone-type-styles.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { ShortcutHelp } from "./shortcut-help.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

const fakeShortcuts = {
  bindings: defaultShortcutBindings("linux"),
  rebind: (_action: ShortcutAction, _binding: string) => ({ rebound: true as const }),
  reset: () => {},
}

for (const viewport of [
  { name: "desktop", width: 1440, height: 900, hasTouch: false },
  { name: "phone", width: 390, height: 844, hasTouch: true },
]) {
  test(`Place 69 ShortcutHelp keeps steady size and zero row jumps on capture and search (${viewport.name})`, async t => {
    const executablePath = chromiumPath()
    if (!executablePath) {
      if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
      return t.skip("Chromium unavailable")
    }
    const { chromium } = await import("playwright-core")
    const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
    t.after(() => browser.close())
    const page = await browser.newPage({ viewport: { width: viewport.width, height: viewport.height }, hasTouch: viewport.hasTouch, reducedMotion: "reduce" })

    const shellEl = document.createElement("div")
    shellEl.className = "shell"
    document.body.className = "terminal-os"
    document.body.append(shellEl)
    const root = createRoot(shellEl)
    t.after(async () => { await act(async () => root.unmount()); shellEl.remove(); document.body.className = "" })

    await act(async () => {
      root.render(<ShortcutHelp shortcuts={fakeShortcuts} onCapture={() => {}} onClose={() => {}} />)
    })

    const paint = async () => {
      const overlay = document.querySelector(".shell-overlay")
      const sheet = document.querySelector<HTMLElement>(".shortcut-sheet")
      if (overlay && !shellEl.contains(overlay)) shellEl.append(overlay)
      if (viewport.hasTouch && sheet) sheet.setAttribute("data-phone-sheet", "")
      const styles = [...document.head.querySelectorAll("style")].map(n => n.outerHTML).join("")
      const phoneCss = viewport.hasTouch ? `${phoneShellStyles}${phoneWorkSheetStyles}${phoneTypeStyles}` : ""
      await page.setContent(`<!doctype html><html data-theme="light"><head><meta name="viewport" content="width=device-width,initial-scale=1"><style>${terminalOsStyles}${overviewStyles}${phoneCss}</style>${styles}</head>${document.body.outerHTML}</html>`)
      await page.locator(".shortcut-sheet").waitFor({ state: "visible", timeout: 5000 })
    }

    const measure = () => page.evaluate(() => {
      const r = (el: Element | null) => {
        if (!el) return null
        const b = el.getBoundingClientRect()
        return { x: Math.round(b.x), y: Math.round(b.y), w: Math.round(b.width), h: Math.round(b.height) }
      }
      const rows = [...document.querySelectorAll(".shortcut-row")].map(row => {
        const btn = row.querySelector<HTMLElement>(".key-binding")
        return {
          action: row.getAttribute("data-action-name"),
          row: r(row),
          btn: r(btn),
          overflow: btn ? btn.scrollWidth - btn.clientWidth : 0,
        }
      })
      return {
        sheet: r(document.querySelector(".shortcut-sheet")),
        list: r(document.querySelector(".shortcut-list")),
        help: r(document.querySelector(".shortcut-help")),
        rows,
      }
    })

    await paint()
    const before = await measure()

    // Press a shortcut button to enter capture mode ("Press the new keys…")
    const firstBtn = document.querySelector<HTMLButtonElement>(".key-binding")
    assert.ok(firstBtn, "renders key-binding buttons")
    await act(async () => { firstBtn.click() })
    await paint()
    const afterPress = await measure()

    assert.deepEqual(afterPress.sheet, before.sheet, `sheet must not resize on capture (${viewport.name})`)
    assert.deepEqual(afterPress.help, before.help, `help footer must not jump on capture (${viewport.name})`)
    for (let i = 0; i < before.rows.length; i += 1) {
      assert.deepEqual(afterPress.rows[i]?.row, before.rows[i]?.row, `row ${before.rows[i]?.action} must not resize or shift on capture (${viewport.name})`)
      assert.deepEqual(afterPress.rows[i]?.btn, before.rows[i]?.btn, `key-binding ${before.rows[i]?.action} must not resize or shift on capture (${viewport.name})`)
      assert.ok((afterPress.rows[i]?.overflow ?? 0) <= 1, `key-binding ${before.rows[i]?.action} must not overflow text (${viewport.name}): overflow=${afterPress.rows[i]?.overflow}`)
    }

    // Type a narrow query in search to filter down to 1 row: sheet height and footer position must not collapse/jump
    const input = document.querySelector<HTMLInputElement>(".command-search input")
    assert.ok(input, "renders search input")
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")?.set
      setter?.call(input, "zzz-no-match")
      input.dispatchEvent(new window.Event("input", { bubbles: true }))
    })
    await paint()
    const afterType = await measure()

    assert.deepEqual(afterType.sheet, before.sheet, `sheet height must not collapse on search typing (${viewport.name})`)
    assert.deepEqual(afterType.list, before.list, `list box must not collapse on search typing (${viewport.name})`)
    assert.deepEqual(afterType.help, before.help, `help footer must not jump on search typing (${viewport.name})`)
  })
}

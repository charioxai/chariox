// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1600 (Priority 1/6): off-screen phone rows using content-visibility:auto must match their rendered
// border-box height via content-box contain-intrinsic-size so scrolling never jumps scrollHeight.
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { chromium, type Page } from "playwright-core"
import { terminalOsStyles } from "@chariox/ui-shell/terminal-os/styles"
import { phoneProgramStyles } from "@chariox/ui-shell/terminal-os/programs/phone/phone-styles"
import { storeStyles } from "@chariox/ui-shell/terminal-os/programs/store-styles"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))

async function measureReveal(page: Page, theme: "light" | "dark", css: string, html: string, scrollerSel: string, itemSel: string, index: number) {
  await page.setContent(`<!doctype html><html><head><meta charset="utf-8"><style>${terminalOsStyles}${css}body{margin:0}</style></head><body><div class="terminal-os" data-theme="${theme}">${html}</div></body></html>`)
  return page.evaluate(async ([sSel, iSel, idx]: readonly [string, string, number]) => {
    const scroller = document.querySelector(sSel)!
    const items = [...document.querySelectorAll(iSel)]
    const target = items[idx]!
    const skippedH = Math.round(target.getBoundingClientRect().height * 10) / 10
    const beforeSH = scroller.scrollHeight
    target.scrollIntoView()
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
    const revealedH = Math.round(target.getBoundingClientRect().height * 10) / 10
    const afterSH = scroller.scrollHeight
    return {
      skippedH,
      revealedH,
      rowDelta: Math.round((revealedH - skippedH) * 10) / 10,
      scrollHeightDelta: afterSH - beforeSH,
    }
  }, [scrollerSel, itemSel, index] as const)
}

for (const theme of ["light", "dark"] as const) {
  test(`phone Recents rows and compact Store cards do not jump in height on scroll reveal (${theme})`, { timeout: 60_000 }, async t => {
    if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return }
    assert.ok(executablePath)
    const browser = await chromium.launch({ executablePath, headless: true, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
    t.after(() => browser.close())
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } })

    const phoneRows = await measureReveal(
      page,
      theme,
      phoneProgramStyles,
      `<div class="phone-window"><div class="phone-body" style="height:500px;overflow:auto"><div class="phone-list">${
        Array.from({ length: 40 }, (_, i) => `<div class="phone-row"><div class="phone-row-main"><div class="phone-row-head"><span class="phone-row-title">Caller ${i}</span></div><span class="phone-row-sub">Mobile · 12:00</span></div><button type="button" class="phone-recent-info">i</button></div>`).join("")
      }</div></div></div>`,
      ".phone-body",
      ".phone-row",
      35,
    )
    assert.ok(Math.abs(phoneRows.rowDelta) <= 1, `phone-row height jumped ${phoneRows.rowDelta}px on reveal (${phoneRows.skippedH}px -> ${phoneRows.revealedH}px)`)
    assert.ok(Math.abs(phoneRows.scrollHeightDelta) <= 2, `phone-list scrollHeight jumped ${phoneRows.scrollHeightDelta}px on reveal`)

    const storeCards = await measureReveal(
      page,
      theme,
      storeStyles,
      `<div class="store-window" data-compact="true" style="height:500px;overflow:auto"><div class="store-grid">${
        Array.from({ length: 30 }, (_, i) => `<div class="store-card" role="button" tabindex="0"><div class="store-card-icon"></div><div class="store-card-meta"><div class="store-card-title-row"><span class="store-card-name">App ${i}</span></div><div class="store-card-summary">Short summary</div></div><span class="store-card-cta">Open</span></div>`).join("")
      }</div></div>`,
      ".store-window",
      ".store-card",
      25,
    )
    assert.ok(Math.abs(storeCards.rowDelta) <= 1, `store-card height jumped ${storeCards.rowDelta}px on reveal (${storeCards.skippedH}px -> ${storeCards.revealedH}px)`)
    assert.ok(Math.abs(storeCards.scrollHeightDelta) <= 2, `store-grid scrollHeight jumped ${storeCards.scrollHeightDelta}px on reveal`)
  })
}

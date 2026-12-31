// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { stylesheet } from "../styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { terminalOsStyles } from "./styles.js"
import { materialStyles } from "./material-styles.js"
import { promptBarStyles } from "./prompt-bar-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { subAgentStyles } from "./sub-agent-styles.js"

const chromePath = [process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"].find(path => path && existsSync(path))
const css = [stylesheet, prototypeStyles, terminalOsStyles, materialStyles, promptBarStyles, phoneShellStyles, phoneWorkSheetStyles, subAgentStyles].join("\n")

test("Sub-agents popup keeps visible 44px move button, right-edge status sign, clear inter-agent spacing, and wrapped settings on phone without changing 1440px", { skip: chromePath ? false : "No local browser installed" }, async t => {
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  const item = (id: string, title: string, machine: string) => `
    <li class="project-tree-item" data-test-item="${id}">
      <div class="sub-agent-entry">
        <div class="project-tree-row nav-row">
          <button type="button" class="project-tree-open" data-test-open="${id}"><span class="tree-name" data-test-title="${id}">${title}</span></button>
          <span class="project-tree-actions">
            <span class="project-session-count" data-test-status="${id}"><span class="agent-dot running"></span></span>
            <button type="button" class="project-disclosure" data-action="move-sub-agent" data-test-move="${id}" aria-label="Move"><svg class="icon" viewBox="0 0 16 16"><circle cx="8" cy="8" r="4"/></svg></button>
            <span class="project-disclosure" data-test-placeholder="${id}" aria-hidden="true"></span>
          </span>
        </div>
        <div class="sub-agent-footer" data-test-footer="${id}">
          <small class="sub-agent-config-line">
            <div class="prompt-settings prompt-settings-full">
              <button type="button" class="prompt-setting" disabled><span>${machine}</span></button>
              <button type="button" class="prompt-setting" disabled><span>project-workspace</span></button>
              <button type="button" class="prompt-setting" disabled><span>default-account</span></button>
              <button type="button" class="prompt-setting" disabled><span>Full access</span></button>
            </div>
          </small>
        </div>
      </div>
    </li>`

  const html = (compact: boolean) => `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
    <style>${css} body { margin: 0; }</style>
    <div class="terminal-os" data-compact="${compact ? "true" : "false"}">
      <div class="shell variant-a" style="width:100vw;height:100vh;">
        <div class="app-popup-layer" style="position:fixed;inset:0;display:grid;place-items:center;padding:8px;box-sizing:border-box;">
          <section class="app-popup work-editor-popup sub-agents-popup" role="dialog" aria-label="Sub-agents">
            <header style="display:flex;align-items:center;justify-content:space-between;padding:8px 12px;">
              <strong>Sub-agents</strong>
              <button type="button" class="window-action" data-test-close aria-label="Close">×</button>
            </header>
            <div data-sub-agents-card>
              <div class="app-popup-body">
                <ul class="tree" style="list-style:none;margin:0;padding:8px;">
                  ${item("a1", "release-helper · Started by Coordinator", "studio-workstation-01")}
                  ${item("a2", "audit-reviewer · Started by Coordinator", "studio-workstation-02")}
                </ul>
              </div>
            </div>
          </section>
        </div>
      </div>
    </div>`

  const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true })
  const page = await ctx.newPage()
  for (const width of [390, 320]) {
    await page.setViewportSize({ width, height: 844 })
    await page.setContent(html(true))
    const m = await page.evaluate(() => {
      const popup = document.querySelector<HTMLElement>(".sub-agents-popup")!
      const close = document.querySelector<HTMLElement>("[data-test-close]")!.getBoundingClientRect()
      const footer1 = document.querySelector<HTMLElement>("[data-test-footer='a1']")!
      const title1 = document.querySelector<HTMLElement>("[data-test-title='a1']")!.getBoundingClientRect()
      const title2 = document.querySelector<HTMLElement>("[data-test-title='a2']")!.getBoundingClientRect()
      const move1 = document.querySelector<HTMLElement>("[data-test-move='a1']")!
      const moveIcon1 = move1.querySelector<SVGElement>(".icon")!
      const placeholder1 = document.querySelector<HTMLElement>("[data-test-placeholder='a1']")!
      const status1 = document.querySelector<HTMLElement>("[data-test-status='a1']")!.getBoundingClientRect()
      const entry1 = document.querySelector<HTMLElement>("[data-test-item='a1'] .sub-agent-entry")!.getBoundingClientRect()
      const entry2 = document.querySelector<HTMLElement>("[data-test-item='a2'] .sub-agent-entry")!.getBoundingClientRect()
      const settings = footer1.querySelector<HTMLElement>(".prompt-settings")!
      const items = [...settings.querySelectorAll<HTMLElement>(".prompt-setting")].map(el => el.getBoundingClientRect())
      const popupRect = popup.getBoundingClientRect()
      const moveRect = move1.getBoundingClientRect()
      const firstChipTop = Math.min(...items.map(r => r.top))
      return {
        popupRight: popupRect.right,
        vw: window.innerWidth,
        closeW: close.width,
        closeH: close.height,
        footerOverflowX: footer1.scrollWidth - footer1.clientWidth,
        maxItemRight: Math.max(...items.map(r => r.right)),
        wrapped: new Set(items.map(r => Math.round(r.top))).size >= 2,
        moveDisplay: getComputedStyle(move1).display,
        moveW: moveRect.width,
        moveH: moveRect.height,
        moveRight: moveRect.right,
        moveIconVis: getComputedStyle(moveIcon1).visibility,
        moveIconOp: Number(getComputedStyle(moveIcon1).opacity),
        placeholderDisplay: getComputedStyle(placeholder1).display,
        statusLeft: status1.left,
        statusRightInset: popupRect.right - status1.right,
        intraAgentGap: firstChipTop - title1.bottom,
        interAgentGap: entry2.top - entry1.bottom,
        title2MinusFooter1: title2.top - footer1.getBoundingClientRect().bottom,
      }
    })
    assert.ok(m.popupRight <= m.vw + 1, `${width}px: popup stays inside viewport (${m.popupRight} <= ${m.vw})`)
    assert.ok(m.closeW >= 44 && m.closeH >= 44, `${width}px: close button >= 44x44 (got ${m.closeW}x${m.closeH})`)
    assert.ok(m.footerOverflowX <= 2, `${width}px: footer settings wrap instead of overflowing horizontally (overflow ${m.footerOverflowX}px)`)
    assert.ok(m.maxItemRight <= m.popupRight + 1, `${width}px: every setting chip stays inside popup (${m.maxItemRight} <= ${m.popupRight})`)
    assert.ok(m.wrapped, `${width}px: long settings list wraps onto multiple lines`)
    assert.notEqual(m.moveDisplay, "none", `${width}px: Move under another agent button stays mounted without hover`)
    assert.ok(m.moveW >= 44 && m.moveH >= 44, `${width}px: Move button is >= 44x44 touch target (got ${m.moveW}x${m.moveH})`)
    assert.equal(m.moveIconVis, "visible", `${width}px: Move button icon is visible without hover on touch phone`)
    assert.ok(m.moveIconOp > 0.5, `${width}px: Move button icon opacity > 0.5 without hover (got ${m.moveIconOp})`)
    assert.equal(m.placeholderDisplay, "none", `${width}px: empty aria-hidden disclosure placeholder takes 0px`)
    assert.ok(m.statusLeft >= m.moveRight - 1, `${width}px: status sign stands to the right of the Move button`)
    assert.ok(m.statusRightInset <= 32, `${width}px: status sign stands at the right edge (inset ${m.statusRightInset}px)`)
    assert.ok(m.interAgentGap >= 20, `${width}px: distinct agents have clear vertical separation (got ${m.interAgentGap}px)`)
    assert.ok(m.title2MinusFooter1 > m.intraAgentGap * 1.5, `${width}px: space between agents (${m.title2MinusFooter1}px) clearly exceeds space inside one agent (${m.intraAgentGap}px)`)
  }
  await ctx.close()

  const widePage = await browser.newPage({ viewport: { width: 1440, height: 900 } })
  await widePage.setContent(html(false))
  const wide = await widePage.evaluate(() => {
    const items = [...document.querySelectorAll<HTMLElement>("[data-test-footer='a1'] .prompt-setting")].map(el => el.getBoundingClientRect())
    const moveIconVis = getComputedStyle(document.querySelector<SVGElement>("[data-test-move='a1'] .icon")!).visibility
    return { rows: new Set(items.map(r => Math.round(r.top))).size, moveIconVis }
  })
  assert.equal(wide.rows, 1, "1440px keeps settings on a single horizontal line")
  assert.equal(wide.moveIconVis, "hidden", "1440px desktop keeps move icon hover-only at rest")
  await widePage.close()
})

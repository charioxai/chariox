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
import { subAgentStyles } from "./sub-agent-styles.js"

const chromePath = [process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"].find(path => path && existsSync(path))
const css = [stylesheet, prototypeStyles, terminalOsStyles, materialStyles, promptBarStyles, phoneShellStyles, subAgentStyles].join("\n")

test("Sub-agents popup wraps settings cleanly inside phone width (390px and 320px) with >=44px close button and keeps 1440px unchanged", { skip: chromePath ? false : "No local browser installed" }, async t => {
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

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
                  <li class="project-tree-item">
                    <div class="project-tree-row nav-row">
                      <button type="button" class="project-tree-open" data-test-open><span class="tree-name">Release helper · Started by Coordinator</span></button>
                      <span class="project-tree-actions">
                        <button type="button" class="project-disclosure" data-test-move aria-label="Move">M</button>
                      </span>
                    </div>
                    <div class="sub-agent-footer" data-test-footer>
                      <small class="sub-agent-config-line">
                        <div class="prompt-settings prompt-settings-full">
                          <button type="button" class="prompt-setting" disabled><span>studio-workstation-01</span></button>
                          <button type="button" class="prompt-setting" disabled><span>project-workspace</span></button>
                          <button type="button" class="prompt-setting" disabled><span>default-account</span></button>
                          <button type="button" class="prompt-setting" disabled><span>Full access</span></button>
                        </div>
                      </small>
                    </div>
                  </li>
                </ul>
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
    const m = await page.evaluate(() => {
      const popup = document.querySelector<HTMLElement>(".sub-agents-popup")!
      const close = document.querySelector<HTMLElement>("[data-test-close]")!.getBoundingClientRect()
      const footer = document.querySelector<HTMLElement>("[data-test-footer]")!
      const settings = document.querySelector<HTMLElement>(".prompt-settings")!
      const items = [...settings.querySelectorAll<HTMLElement>(".prompt-setting")].map(el => el.getBoundingClientRect())
      return {
        popupRight: popup.getBoundingClientRect().right,
        vw: window.innerWidth,
        closeW: close.width,
        closeH: close.height,
        footerOverflowX: footer.scrollWidth - footer.clientWidth,
        maxItemRight: Math.max(...items.map(r => r.right)),
        popupInnerRight: popup.getBoundingClientRect().right,
        wrapped: new Set(items.map(r => Math.round(r.top))).size >= 2,
      }
    })
    assert.ok(m.popupRight <= m.vw + 1, `${width}px: popup stays inside viewport (${m.popupRight} <= ${m.vw})`)
    assert.ok(m.closeW >= 44 && m.closeH >= 44, `${width}px: close button >= 44x44 (got ${m.closeW}x${m.closeH})`)
    assert.ok(m.footerOverflowX <= 2, `${width}px: footer settings wrap instead of overflowing horizontally (overflow ${m.footerOverflowX}px)`)
    assert.ok(m.maxItemRight <= m.popupInnerRight + 1, `${width}px: every setting chip stays inside popup (${m.maxItemRight} <= ${m.popupInnerRight})`)
    assert.ok(m.wrapped, `${width}px: long settings list wraps onto multiple lines`)
  }

  await page.setViewportSize({ width: 1440, height: 900 })
  await page.setContent(html(false))
  const wide = await page.evaluate(() => {
    const items = [...document.querySelectorAll<HTMLElement>(".prompt-setting")].map(el => el.getBoundingClientRect())
    return { rows: new Set(items.map(r => Math.round(r.top))).size }
  })
  assert.equal(wide.rows, 1, "1440px keeps settings on a single horizontal line")
  await page.close()
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { interactionCardStyles } from "./interaction-card-styles.js"
import { messagesProgramStyles } from "./programs/messages/messages-styles.js"
import { phoneProgramStyles } from "./programs/phone/phone-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Messages Send, Phone Delete confirm, and Sudo Revoke buttons keep constant width while busy", async t => {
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
    const html = (busy: boolean) => `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${messagesProgramStyles}${phoneProgramStyles}${interactionCardStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div style="display:flex;flex-direction:column;align-items:flex-start;gap:12px">
        <div style="display:flex;gap:8px"><button type="button" class="messages-btn messages-btn-primary" data-action="messages-compose-send">${busy ? "Sending…" : "Send"}</button></div>
        <div style="display:flex;gap:8px"><button type="button" class="button-danger" data-solid="true" data-action="phone-delete-confirm">${busy ? "Deleting…" : "Delete"}</button></div>
        <div style="display:flex;gap:8px"><button type="button" class="work-delete" data-sudo-revoke>${busy ? "Revoking…" : "Revoke"}</button></div>
      </div></div></div></body></html>`

    const widths = () => page.evaluate(() => ({
      send: Math.round(document.querySelector('[data-action="messages-compose-send"]')!.getBoundingClientRect().width),
      phoneDel: Math.round(document.querySelector('[data-action="phone-delete-confirm"]')!.getBoundingClientRect().width),
      revoke: Math.round(document.querySelector("[data-sudo-revoke]")!.getBoundingClientRect().width),
    }))

    await page.setContent(html(false))
    const idle = await widths()
    await page.setContent(html(true))
    const active = await widths()
    await page.close()

    assert.ok(idle.send < 200 && idle.phoneDel < 200 && idle.revoke < 200, `width=${width}: buttons must shrink-wrap: ${JSON.stringify(idle)}`)
    assert.deepEqual(active, idle, `width=${width}: button widths must stay identical while busy: ${JSON.stringify({ idle, active })}`)
  }
})

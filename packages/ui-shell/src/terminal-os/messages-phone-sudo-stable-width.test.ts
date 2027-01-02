// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { act, createElement } from "react"
import { createRoot } from "react-dom/client"
import { InteractionStripes, sudoStripeStyles } from "./interaction-stripes.js"
import { messagesProgramStyles } from "./programs/messages/messages-styles.js"
import { phoneProgramStyles } from "./programs/phone/phone-styles.js"
import { terminalOsStyles } from "./styles.js"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("SudoStripe installs its button-width stylesheet without InteractionCards", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => {
    act(() => root.unmount())
    host.remove()
  })

  await act(async () => {
    root.render(createElement(InteractionStripes, {
      sudoWindows: [{ entryId: "sudo:1", agentId: "agent-1", expiresAtMs: Date.now() + 15 * 60_000, durationMinutes: 60, revision: 1, warned: false }],
      passkeys: [],
      actions: {
        answer: async () => {},
        sudo: async () => {},
        passkey: () => false,
      },
    }))
  })

  const sheet = document.head.querySelector('style[data-chariox-sheet="sudo-stripe"]')
  assert.ok(sheet?.textContent?.includes("[data-sudo-revoke]"), "SudoStripe must install sudo-stripe styles on mount")
  assert.ok(sheet?.textContent?.includes("[data-sudo-extend]"), "SudoStripe must install extend width rule on mount")
  assert.ok(host.querySelector(".work-icon-action.work-choice.work-delete[data-sudo-revoke]"), "SudoStripe renders CardButton classes on Revoke")
})

test("Messages Send, Phone Delete confirm, and Sudo Extend/Revoke buttons keep constant width while busy", async t => {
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
    const html = (busy: boolean) => `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}${messagesProgramStyles}${phoneProgramStyles}${sudoStripeStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div style="display:flex;flex-direction:column;align-items:flex-start;gap:12px">
        <div style="display:flex;gap:8px"><button type="button" class="messages-btn messages-btn-primary" data-action="messages-compose-send">${busy ? "Sending…" : "Send"}</button></div>
        <div style="display:flex;gap:8px"><button type="button" class="button-danger" data-solid="true" data-action="phone-delete-confirm">${busy ? "Deleting…" : "Delete"}</button></div>
        <div class="agent-pane"><div class="agent-work-stack"><article class="agent-work-item" data-work-choice="true"><span class="work-kind">Sudo</span><span class="work-copy"><span>15m left</span></span><span class="work-actions">
          <button type="button" class="work-icon-action work-choice" data-sudo-extend>${busy ? "Extending…" : "Extend"}</button>
          <button type="button" class="work-icon-action work-choice work-delete" data-sudo-revoke>${busy ? "Revoking…" : "Revoke"}</button>
        </span></article></div></div>
      </div></div></div></body></html>`

    const widths = () => page.evaluate(() => ({
      send: Math.round(document.querySelector('[data-action="messages-compose-send"]')!.getBoundingClientRect().width),
      phoneDel: Math.round(document.querySelector('[data-action="phone-delete-confirm"]')!.getBoundingClientRect().width),
      extend: Math.round(document.querySelector("[data-sudo-extend]")!.getBoundingClientRect().width),
      revoke: Math.round(document.querySelector("[data-sudo-revoke]")!.getBoundingClientRect().width),
      revokeX: Math.round(document.querySelector("[data-sudo-revoke]")!.getBoundingClientRect().x),
    }))

    await page.setContent(html(false))
    const idle = await widths()
    await page.setContent(html(true))
    const active = await widths()
    await page.close()

    assert.ok(idle.send < 200 && idle.phoneDel < 200 && idle.extend < 200 && idle.revoke < 200, `width=${width}: buttons must shrink-wrap: ${JSON.stringify(idle)}`)
    assert.deepEqual(active, idle, `width=${width}: button widths and Revoke x must stay identical while busy: ${JSON.stringify({ idle, active })}`)
  }
})

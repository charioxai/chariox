// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { act, createElement } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { tokenStyles } from "../styles/tokens.js"
import { RoomInvite, roomInviteActionStyles } from "./room-invite.js"
import { terminalOsStyles } from "./styles.js"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("RoomInvite installs its dialog action width stylesheet on mount", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => {
    act(() => root.unmount())
    host.remove()
  })

  await act(async () => {
    root.render(createElement(RoomInvite, {
      navigator: { prompts: { inviteLink: async () => "https://example.test/invite" } } as unknown as Navigator,
      kernelId: "k1" as KernelId,
      roomId: "r1",
      title: "Demo",
      close: () => {},
    }))
  })

  const sheet = document.head.querySelector('style[data-chariox-sheet="room-invite-actions"]')
  assert.ok(sheet?.textContent?.includes('[data-action="copy-invite-link"]'), "RoomInvite must install dialog action width styles on mount")
})

test("RoomInvite Copy and submit buttons keep constant width across Copy/Copied and Create link/Done", async t => {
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
    const html = (copied: boolean, done: boolean) => `<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${roomInviteActionStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="app-popup work-editor-popup"><div class="app-popup-body">
        <form data-room-invite>
          <div class="dialog-actions">
            <button type="button" class="button-secondary" data-action="copy-invite-link"><span class="icon" style="width:14px;height:14px;display:inline-block"></span>${copied ? "Copied" : "Copy"}</button>
            <button type="submit" class="button-inverted">${done ? "Done" : "Create link"}</button>
          </div>
        </form>
      </div></div></div></div></body></html>`

    const measure = () => page.evaluate(() => ({
      copyW: Math.round(document.querySelector('[data-action="copy-invite-link"]')!.getBoundingClientRect().width),
      submitW: Math.round(document.querySelector('[data-room-invite] button[type="submit"]')!.getBoundingClientRect().width),
      copyX: Math.round(document.querySelector('[data-action="copy-invite-link"]')!.getBoundingClientRect().x),
    }))

    await page.setContent(html(false, false))
    const initial = await measure()
    await page.setContent(html(true, true))
    const after = await measure()
    await page.close()

    assert.ok(initial.copyW < 200 && initial.submitW < 200, `width=${width}: invite buttons must shrink-wrap: ${JSON.stringify(initial)}`)
    assert.deepEqual(after, initial, `width=${width}: invite buttons must keep constant width and x: ${JSON.stringify({ initial, after })}`)
  }
})

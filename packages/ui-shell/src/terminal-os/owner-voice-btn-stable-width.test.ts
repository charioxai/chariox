// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { act, createElement } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId, OutlineKernel } from "@chariox/terminal-domain"
import type { VoiceStatus } from "@chariox/terminal-domain/voice"
import { tokenStyles } from "../styles/tokens.js"
import { OwnerVoiceSettings, ownerVoiceSettingsStyles } from "./owner-voice-settings.js"
import { terminalOsStyles } from "./styles.js"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("OwnerVoiceSettings installs its record button width stylesheet on mount", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => {
    act(() => root.unmount())
    host.remove()
  })

  await act(async () => {
    root.render(createElement(OwnerVoiceSettings, {
      voice: { recordOwnerVoice: async () => ({} as VoiceStatus), deleteOwnerVoice: async () => ({} as VoiceStatus) },
      microphone: undefined,
      kernel: { id: "k1" as KernelId, name: "Machine", connectivity: { state: "connected" }, rooms: [] } as unknown as OutlineKernel,
      recordedAtMs: null,
      pause: () => {},
      refresh: () => {},
      changed: () => {},
    }))
  })

  const sheet = document.head.querySelector('style[data-chariox-sheet="owner-voice-settings"]')
  assert.ok(sheet?.textContent?.includes('[data-action="record-owner-voice"]'), "OwnerVoiceSettings must install record button width styles on mount")
  assert.ok(host.querySelector('[data-action="record-owner-voice"]'), "OwnerVoiceSettings renders record button")
})

test("Owner voice Record button keeps constant width between Record my voice and Record again", async t => {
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
    const html = (recorded: boolean) => `<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${ownerVoiceSettingsStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div data-owner-voice style="display:grid;gap:8px;width:360px">
        <div class="dialog-actions">
          <button type="button" class="button-danger" data-action="delete-owner-voice">Delete my voice</button>
          <button type="button" class="button-inverted" data-action="record-owner-voice">${recorded ? "Record again" : "Record my voice"}</button>
        </div>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => ({
      w: Math.round(document.querySelector('[data-action="record-owner-voice"]')!.getBoundingClientRect().width),
      deleteX: Math.round(document.querySelector('[data-action="delete-owner-voice"]')!.getBoundingClientRect().x),
    }))

    await page.setContent(html(false))
    const first = await measure()
    await page.setContent(html(true))
    const again = await measure()
    await page.close()

    assert.ok(first.w < 220, `width=${width}: record button must shrink-wrap: ${first.w}`)
    assert.deepEqual(again, first, `width=${width}: record button width and Delete x must stay identical: ${JSON.stringify({ first, again })}`)
  }
})

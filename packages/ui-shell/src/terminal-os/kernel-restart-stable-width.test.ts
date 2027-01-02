// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { act, createElement } from "react"
import { createRoot } from "react-dom/client"
import { kernelRestartMinimumProtocolVersion, type KernelId } from "@chariox/terminal-domain"
import { tokenStyles } from "../styles/tokens.js"
import { KernelRestartButton, kernelRestartButtonStyles } from "./kernel-restart-button.js"
import { terminalOsStyles } from "./styles.js"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("KernelRestartButton installs its stable-width stylesheet on mount", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => {
    act(() => root.unmount())
    host.remove()
  })

  await act(async () => {
    root.render(createElement(KernelRestartButton, {
      kernel: { id: "k1" as KernelId, name: "Machine", connectivity: { state: "connected", protocol: kernelRestartMinimumProtocolVersion } },
      restart: async () => {},
    }))
  })

  const sheet = document.head.querySelector('style[data-chariox-sheet="kernel-restart-button"]')
  assert.ok(sheet?.textContent?.includes('[data-action="restart-kernel"]'), "KernelRestartButton must install its width stylesheet on mount")
  assert.ok(host.querySelector('button[data-action="restart-kernel"]'), "KernelRestartButton renders restart button")
})

test("KernelRestartButton keeps constant width while restarting", async t => {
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
    const html = (busy: boolean) => `<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${kernelRestartButtonStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div style="display:flex;align-items:center;gap:8px;width:360px">
        <button type="button" class="button-secondary" data-action="restart-kernel" data-restart="${busy ? "restarting" : "idle"}">${busy ? "Restarting…" : "Restart"}</button>
        <button type="button" class="button-secondary" data-neighbor>Unlink</button>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => ({
      w: Math.round(document.querySelector('[data-action="restart-kernel"]')!.getBoundingClientRect().width),
      neighborX: Math.round(document.querySelector("[data-neighbor]")!.getBoundingClientRect().x),
    }))

    await page.setContent(html(false))
    const idle = await measure()
    await page.setContent(html(true))
    const busy = await measure()
    await page.close()

    assert.ok(idle.w < 200, `width=${width}: restart button must shrink-wrap: ${idle.w}`)
    assert.deepEqual(busy, idle, `width=${width}: restart button width and neighbor x must stay identical while restarting: ${JSON.stringify({ idle, busy })}`)
  }
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { PaneFind } from "./pane-find.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

for (const viewport of [
  { name: "desktop", width: 1200, height: 800 },
  { name: "phone", width: 390, height: 844 },
]) {
  test(`Place 68 PaneFind keeps input width steady when typing triggers the match counter (${viewport.name})`, async t => {
    const executablePath = chromiumPath()
    if (!executablePath) {
      if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
      return t.skip("Chromium unavailable")
    }
    const { chromium } = await import("playwright-core")
    const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
    t.after(() => browser.close())
    const page = await browser.newPage({ viewport: { width: viewport.width, height: viewport.height }, reducedMotion: "reduce" })

    const host = document.createElement("div")
    host.className = "terminal-os"
    const head = document.createElement("div")
    head.className = "agent-head"
    const transcript = document.createElement("div")
    transcript.textContent = "alpha beta alpha"
    host.append(head, transcript)
    document.body.append(host)
    const root = createRoot(head)
    t.after(async () => { await act(async () => root.unmount()); host.remove() })

    await act(async () => {
      root.render(<PaneFind scroll={{ current: transcript }} request={1} close={() => {}} />)
    })

    const paint = async () => {
      const styles = [...document.head.querySelectorAll("style")].map(n => n.outerHTML).join("")
      await page.setContent(`<!doctype html><html data-theme="light"><head><meta name="viewport" content="width=device-width,initial-scale=1"><style>${terminalOsStyles}${phoneShellStyles}</style>${styles}</head><body>${host.outerHTML}</body></html>`)
    }

    const inputWidth = () => page.evaluate(() => Math.round(document.querySelector(".pane-find input")!.getBoundingClientRect().width))

    await paint()
    const before = await inputWidth()

    const input = head.querySelector<HTMLInputElement>("[data-pane-find]")!
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")?.set
      setter?.call(input, "alpha")
      input.dispatchEvent(new window.Event("input", { bubbles: true }))
    })
    await paint()
    const after = await inputWidth()

    assert.equal(after, before, `PaneFind input must not shrink when match counter appears (${viewport.name})`)
  })
}

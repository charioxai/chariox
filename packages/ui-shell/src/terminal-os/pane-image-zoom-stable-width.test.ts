// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { act, createElement } from "react"
import { createRoot } from "react-dom/client"
import { tokenStyles } from "../styles/tokens.js"
import { PaneImage, paneImagePreviewZoomStyles } from "./pane-images.js"
import { terminalOsStyles } from "./styles.js"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("PaneImage installs its preview zoom button width stylesheet on mount", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => {
    act(() => root.unmount())
    host.remove()
  })

  await act(async () => {
    root.render(createElement(PaneImage, { src: "data:image/png;base64,iVBORw0KGgo=", caption: "demo" }))
  })

  const sheet = document.head.querySelector('style[data-chariox-sheet="pane-image-preview-zoom"]')
  assert.ok(sheet?.textContent?.includes("button[aria-pressed]"), "PaneImage must install preview zoom button width styles on mount")
})

test("Image preview zoom toggle button keeps constant width between 100% and Fit to window", async t => {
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
    const html = (actual: boolean) => `<!doctype html><html data-theme="light"><head><style>${tokenStyles}${terminalOsStyles}${paneImagePreviewZoomStyles}</style></head><body>
      <div class="terminal-os"><div class="shell"><div class="app-popup ap-image-preview">
        <div class="ap-preview-actions">
          <span data-counter>1 / 3</span>
          <button type="button" class="button-secondary" data-compact="true" aria-pressed="${actual}">${actual ? "Fit to window" : "100%"}</button>
        </div>
      </div></div></div></body></html>`

    const measure = () => page.evaluate(() => ({
      w: Math.round(document.querySelector(".ap-preview-actions > button[aria-pressed]")!.getBoundingClientRect().width),
      counterX: Math.round(document.querySelector("[data-counter]")!.getBoundingClientRect().x),
    }))

    await page.setContent(html(false))
    const hundred = await measure()
    await page.setContent(html(true))
    const fit = await measure()
    await page.close()

    assert.ok(hundred.w < 200, `width=${width}: zoom button must shrink-wrap: ${hundred.w}`)
    assert.deepEqual(fit, hundred, `width=${width}: zoom button width and counter x must stay identical across 100% / Fit to window: ${JSON.stringify({ hundred, fit })}`)
  }
})

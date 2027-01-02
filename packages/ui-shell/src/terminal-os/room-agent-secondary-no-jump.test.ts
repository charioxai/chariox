// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { prototypeStyles } from "./prototype-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromiumPath = () =>
  [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))

test("Place 1 room-agent-secondary reserves 20px min-height so late provider icon arrival does not grow the row", async t => {
  assert.match(
    prototypeStyles,
    /\.terminal-os \.room-agent-secondary\s*\{[^}]*min-height:\s*var\(--size-20\);/,
    ".room-agent-secondary must reserve var(--size-20) height for the 20px provider icon slot",
  )

  const executablePath = chromiumPath()
  if (!executablePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chromium required")
    return t.skip("Chromium unavailable")
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, reducedMotion: "reduce" })

  const html = (hasProvider: boolean) => `<!doctype html><html data-theme="light"><head><style>${terminalOsStyles}</style></head><body>
    <div class="terminal-os">
      <button class="nav-row inner-list-row nav-row-compact room-agent-row">
        <span class="room-agent-content">
          <span class="room-agent-primary"><strong>builder</strong></span>
          <span class="room-agent-secondary" id="sec">
            <span class="room-agent-worktree"><span>main</span></span>
            ${hasProvider ? '<span class="room-agent-provider"><span class="provider-icon"></span></span>' : ""}
          </span>
        </span>
      </button>
      <button class="nav-row inner-list-row nav-row-compact room-agent-row agents-row">
        <span class="room-agent-content">
          <span class="room-agent-primary"><strong>idle</strong></span>
          <span class="room-agent-secondary" id="empty-sec" data-empty="true"></span>
        </span>
      </button>
    </div></body></html>`

  const measure = () => page.evaluate(() => ({
    secH: Math.round(document.querySelector("#sec")!.getBoundingClientRect().height),
    emptyH: Math.round(document.querySelector("#empty-sec")!.getBoundingClientRect().height),
  }))

  await page.setContent(html(false))
  const before = await measure()
  await page.setContent(html(true))
  const after = await measure()

  assert.equal(before.secH, after.secH, `.room-agent-secondary height must not grow when provider icon arrives: ${before.secH} -> ${after.secH}`)
  assert.equal(after.emptyH, 0, ".agents-row .room-agent-secondary[data-empty=true] must remain hidden")
})

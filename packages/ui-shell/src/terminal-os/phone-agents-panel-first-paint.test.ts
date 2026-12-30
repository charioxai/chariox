// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { phoneShellStyles } from "./phone-shell-styles.js"

test("phone Agents Panel keeps time labels uncut ([data-has-time=true] width: auto) and paints rows 1-16 per section on Frame 1", () => {
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\]\s+\.room-agent-primary\[data-idle-dot="true"\]\s*\{\s*--room-agent-state-width:\s*var\(--density-row-compact\);/,
    "idle-dot rows set compact state width via --room-agent-state-width",
  )
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\]\s+\.room-agent-state\[data-has-time="true"\]\s*\{\s*width:\s*auto;\s*min-width:\s*var\(--density-row-compact\);\s*flex:\s*none;\s*\}/,
    "time-bearing agent state must override width/flex so '3m' never truncates to '3..'",
  )
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\]\s+\.agents-item\s*\{\s*content-visibility:\s*auto;\s*contain-intrinsic-size:/,
    "off-screen rows keep content-visibility: auto and contain-intrinsic-size (Wave 15)",
  )
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\]\s+\.agents-item:nth-of-type\(-n \+ 16\)\s*\{\s*content-visibility:\s*visible;\s*\}/,
    "first 16 .agents-item rows per section (ceil(672px / 44px) for tallest phone 440x956) override content-visibility to visible, ignoring <header class='agents-section-header'>",
  )
})

test("phone Agents Panel real browser (390x844, 430x932, 440x956): multiple status headings and rows 1-16 stay content-visibility: visible while row 17+ stays auto", async () => {
  const chromePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome-stable", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))
  if (!chromePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") {
      assert.fail("Chrome/Chromium binary is required when REQUIRE_BROWSER_TESTS=1 or CI=true")
    }
    return
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  try {
    for (const [width, height] of [[390, 844], [430, 932], [440, 956]] as const) {
      const page = await browser.newPage({ viewport: { width, height }, isMobile: true, hasTouch: true })
      const section = (name: string, count: number) => `<section class="agents-section"><header class="agents-section-header" style="min-height:44px">${name}</header>${Array.from({ length: count }, (_, i) => `<div class="room-agent-item agents-item" data-sec="${name}" data-idx="${i + 1}" style="min-height:44px">Agent ${name} ${i + 1}</div>`).join("")}</section>`
      // Model the real phone Start panel chrome above the list (~240px for search + assistants + room agents header/filters)
      await page.setContent(`<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><style>:root{--px:1px;--touch-target:44px;}${phoneShellStyles}</style></head><body style="margin:0"><div class="terminal-os"><div class="agents-panel" data-phone-start-panel="true"><div style="height:240px"></div>${section("working", 3)}${section("waiting", 3)}${section("idle", 25)}</div></div></body></html>`)
      const res = await page.evaluate(() => {
        const items = [...document.querySelectorAll<HTMLElement>(".agents-item")]
        const idle = items.filter(el => el.dataset.sec === "idle")
        const visibleBottom = items
          .filter(el => getComputedStyle(el).contentVisibility === "visible")
          .reduce((max, el) => Math.max(max, el.getBoundingClientRect().bottom), 0)
        return {
          workingAllVisible: items.filter(el => el.dataset.sec === "working").every(el => getComputedStyle(el).contentVisibility === "visible"),
          waitingAllVisible: items.filter(el => el.dataset.sec === "waiting").every(el => getComputedStyle(el).contentVisibility === "visible"),
          idle1To16Visible: idle.slice(0, 16).every(el => getComputedStyle(el).contentVisibility === "visible"),
          idle17Auto: getComputedStyle(idle[16]!).contentVisibility,
          visibleBottom: Math.round(visibleBottom),
          viewportHeight: window.innerHeight,
        }
      })
      assert.equal(res.workingAllVisible, true, `${width}x${height}: Working rows all visible`)
      assert.equal(res.waitingAllVisible, true, `${width}x${height}: Waiting rows all visible`)
      assert.equal(res.idle1To16Visible, true, `${width}x${height}: Idle rows 1..16 all visible (ignoring <header>)`)
      assert.equal(res.idle17Auto, "auto", `${width}x${height}: Idle row 17 keeps content-visibility: auto`)
      assert.ok(res.visibleBottom >= res.viewportHeight, `${width}x${height}: visible rows cover full viewport height (${res.visibleBottom} >= ${res.viewportHeight})`)
      await page.close()
    }
  } finally {
    await browser.close()
  }
})

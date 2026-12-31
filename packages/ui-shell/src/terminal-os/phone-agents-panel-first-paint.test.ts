// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { phoneShellStyles } from "./phone-shell-styles.js"

test("phone Agents Panel keeps time labels uncut ([data-has-time=true] width: auto) and paints marked first-paint rows via data-first-paint-row with containment", () => {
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
    /\.agents-panel\[data-phone-start-panel\]\s+\.agents-item\[data-first-paint-row="true"\]\s*\{\s*content-visibility:\s*visible;\s*contain:\s*layout style paint;\s*\}/,
    "first 16 .agents-item rows across the whole list override content-visibility to visible via data-first-paint-row while preserving layout/style/paint containment",
  )
  assert.doesNotMatch(
    phoneShellStyles,
    /\.agents-item:nth-of-type\(/,
    "must not use per-section :nth-of-type, which paints every row when grouped into small Room sections",
  )
})

test("phone Agents Panel real browser (390x844, 430x932, 440x956): only the first 16 rows of the whole list are content-visibility: visible in both status and 50-room-x-4 / 200-room-x-1 groupings", async () => {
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
    const buildSections = (specs: readonly [string, number][]) => {
      let globalIndex = 0
      return specs.map(([name, count]) => {
        const rows = Array.from({ length: count }, (_, i) => {
          const mark = globalIndex < 16 ? ` data-first-paint-row="true"` : ""
          globalIndex += 1
          return `<div class="room-agent-item agents-item" data-sec="${name}" data-idx="${i + 1}"${mark} style="min-height:44px">Agent ${name} ${i + 1}</div>`
        }).join("")
        return `<section class="agents-section"><header class="agents-section-header" style="min-height:44px">${name}</header>${rows}</section>`
      }).join("")
    }
    const shapes: readonly [string, readonly [string, number][]][] = [
      ["status", [["working", 3], ["waiting", 3], ["idle", 25]]],
      ["rooms-50x4", Array.from({ length: 50 }, (_, i) => [`room-${i + 1}`, 4] as [string, number])],
      ["rooms-200x1", Array.from({ length: 200 }, (_, i) => [`room-${i + 1}`, 1] as [string, number])],
    ]
    for (const [width, height] of [[390, 844], [430, 932], [440, 956]] as const) {
      for (const [shapeName, specs] of shapes) {
        const page = await browser.newPage({ viewport: { width, height }, isMobile: true, hasTouch: true })
        await page.setContent(`<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><style>:root{--px:1px;--touch-target:44px;}${phoneShellStyles}</style></head><body style="margin:0"><div class="terminal-os"><div class="agents-panel" data-phone-start-panel="true"><div style="height:240px"></div>${buildSections(specs)}</div></div></body></html>`)
        const res = await page.evaluate(() => {
          const items = [...document.querySelectorAll<HTMLElement>(".agents-item")]
          const visible = items.filter(el => getComputedStyle(el).contentVisibility === "visible")
          const visibleBottom = visible.reduce((max, el) => Math.max(max, el.getBoundingClientRect().bottom), 0)
          const first16AllVisible = items.slice(0, 16).every(el => getComputedStyle(el).contentVisibility === "visible")
          const first16Contained = items.slice(0, 16).every(el => {
            const c = getComputedStyle(el).contain
            return c === "content" || (c.includes("layout") && c.includes("style") && c.includes("paint"))
          })
          const restAllAuto = items.slice(16).every(el => getComputedStyle(el).contentVisibility === "auto")
          return {
            total: items.length,
            visibleCount: visible.length,
            first16AllVisible,
            first16Contained,
            restAllAuto,
            visibleBottom: Math.round(visibleBottom),
            viewportHeight: window.innerHeight,
          }
        })
        assert.equal(res.visibleCount, 16, `${width}x${height} ${shapeName}: exactly 16 rows painted (got ${res.visibleCount} of ${res.total})`)
        assert.equal(res.first16AllVisible, true, `${width}x${height} ${shapeName}: first 16 rows of whole list are content-visibility: visible`)
        assert.equal(res.first16Contained, true, `${width}x${height} ${shapeName}: first 16 rows preserve contain: layout style paint`)
        assert.equal(res.restAllAuto, true, `${width}x${height} ${shapeName}: rows 17..${res.total} keep content-visibility: auto`)
        assert.ok(res.visibleBottom >= res.viewportHeight, `${width}x${height} ${shapeName}: visible rows cover full viewport height (${res.visibleBottom} >= ${res.viewportHeight})`)
        await page.close()
      }
    }
  } finally {
    await browser.close()
  }
})

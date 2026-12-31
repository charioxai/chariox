// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Measured in a real browser: on the phone's Start panel the time since an agent last worked is never cut ("2m", not "2…"),
// and the name and the dot of a row stand still when the agent starts or stops working (Row 2993).
import "../test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { formatElapsed, type PersonAgentRow } from "@chariox/terminal-domain"
import { renderToStaticMarkup } from "react-dom/server"
import { phoneShellStyles } from "../phone-shell-styles.js"
import { terminalOsStyles } from "../styles.js"
import { AgentRow } from "./agents-panel-parts.js"

const chromePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
  .find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))
const now = 1_800_000_000_000
const minute = 60_000, hour = 60 * minute, day = 24 * hour
const row = (name: string, more: Partial<PersonAgentRow>): PersonAgentRow => ({
  kernel_id: "k1", machine: "studio", room_id: "r1", room_name: "Release", agent_id: name, name, status: "idle", provider: "claude",
  project: null, worktree: { kind: "folder", label: "~/work" }, last_active_ms: null, unreachable: false, waiting_on: null, ...more,
} as unknown as PersonAgentRow)

test("the phone's Start panel shows the whole time of every agent row, and a row stands still when its state changes", async t => {
  if (!chromePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chrome/Chromium binary is required")
    t.skip("no Chrome binary found")
    return
  }
  const ages = [2 * minute, 59 * minute, 23 * hour, 23 * hour + 59 * minute, 12 * day]
  const rows = [
    ...ages.map(ago => row(formatElapsed(now - ago, now), { last_active_ms: now - ago })),
    row("just now", { last_active_ms: now - 1000 }),
    row("working", { status: "working", last_active_ms: now - 2 * minute }),
  ]
  const markup = renderToStaticMarkup(<div className="agents-list">
    {rows.map(each => <AgentRow key={each.agent_id} row={each} where={{ machine: "studio", project: null, room: "Release" }} chip active={false} menuOpen={false} now={now} />)}
  </div>)
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  for (const width of [390, 320]) {
    const tab = await browser.newPage({ viewport: { width, height: 844 }, isMobile: true, hasTouch: true })
    await tab.setContent(`<!doctype html><html><head><meta name="viewport" content="width=device-width,initial-scale=1"><style>${terminalOsStyles}${phoneShellStyles}</style></head><body><div class="terminal-os" data-look="original"><div class="shell variant-a"><aside class="agents-panel" data-phone-start-panel data-width="compact">${markup}</aside></div></div></body></html>`)
    const seen = await tab.evaluate(() => [...document.querySelectorAll<HTMLElement>(".agents-row")].map(each => {
      const time = each.querySelector<HTMLElement>("time"), dot = each.querySelector(".agent-dot")!.getBoundingClientRect(), name = each.querySelector("strong")!
      return { name: name.textContent!, time: time?.textContent, shown: time?.clientWidth ?? 0, needs: time?.scrollWidth ?? 0, nameLeft: name.getBoundingClientRect().left, dotCentre: dot.left + dot.width / 2 }
    }))
    await tab.close()
    assert.equal(seen.length, rows.length)
    for (const each of seen.slice(0, ages.length)) {
      assert.equal(each.time, each.name, `the row shows its own time at ${width}px`)
      assert.ok(each.shown >= each.needs, `"${each.time}" must not be cut at ${width}px: ${JSON.stringify(each)}`)
    }
    for (const each of seen) {
      assert.ok(Math.abs(each.nameLeft - seen[0]!.nameLeft) < 0.5, `the name stands still at ${width}px: ${JSON.stringify(seen)}`)
      assert.ok(Math.abs(each.dotCentre - seen[0]!.dotCentre) < 0.5, `the dot stands still at ${width}px: ${JSON.stringify(seen)}`)
    }
  }
})

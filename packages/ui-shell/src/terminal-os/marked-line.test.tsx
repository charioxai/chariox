// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3291 (Place 83 marked-line):
// - No extra left vertical line on highlighted/marked rows, tabs, settings, menus, pickers, or Mail rows.
// - One shared filled background rule; keyboard :focus-visible ring stays intact in light & dark.
// - Sole exception: Room .inner-panel-tabs .view-visible ONLY when >1 part is open, using non-shifting inset shadow (0 px jump).
import assert from "node:assert/strict"
import { existsSync, readFileSync } from "node:fs"
import { fileURLToPath } from "node:url"
import test, { type TestContext } from "node:test"
import { themeById, tokenDeclarations, themeDeclarations } from "@chariox/terminal-os-model"
import { materialStyles } from "./material-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { roomMultiOpenViews } from "./room-multi-open.js"
import { roomViewStyles } from "./room-view-styles.js"
import { terminalOsStyles } from "./styles.js"

const requireBrowser = process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true"
const chromePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
  .find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))

async function chrome(t: TestContext) {
  if (!chromePath) {
    if (requireBrowser) assert.fail("Chrome/Chromium binary is required when REQUIRE_BROWSER_TESTS=1 or CI=true")
    t.skip("no Chrome binary found")
    return null
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  return browser
}

test("row 3291: --glass-accent-bar is removed from material-styles, prototype work-choice has no left border, and Room .view-visible uses inset shadow without layout jump", () => {
  assert.doesNotMatch(materialStyles, /--glass-accent-bar/, "material-styles must not declare or use --glass-accent-bar")
  assert.doesNotMatch(prototypeStyles, /\.agent-work-item\[data-work-choice="true"\][^}]*border-left\s*:/, "work-choice row must not paint a left vertical border")
  const viewVisibleRule = roomViewStyles.match(/\.inner-panel-tabs\s+\.view-visible\s*\{([^}]*)\}/)
  assert.ok(viewVisibleRule, "room-view-styles defines .inner-panel-tabs .view-visible")
  assert.doesNotMatch(viewVisibleRule[1]!, /border-left\s*:/, ".view-visible must not use border-left (causes horizontal jump)")
  assert.match(viewVisibleRule[1]!, /box-shadow\s*:\s*inset\b/, ".view-visible must use non-shifting inset box-shadow")

  const mailCssPath = fileURLToPath(new URL("../../../../apps/mail/ui/styles.css", import.meta.url))
  if (existsSync(mailCssPath)) {
    const mailCss = readFileSync(mailCssPath, "utf8")
    assert.doesNotMatch(mailCss, /\.msg-row\.checked\s*\{[^}]*box-shadow\s*:\s*inset/, "Mail .msg-row.checked must not paint a left vertical line")
    assert.match(mailCss, /\.msg-row\.checked\s*\{\s*background:\s*var\(--surface-selected\);\s*\}/, "Mail .msg-row.checked uses lighter fill")
    assert.match(mailCss, /\.msg-row\.selected\s*\{\s*background:\s*color-mix\(/, "Mail .msg-row.selected uses stronger open-row fill")
  }
  const viewTabActiveRule = roomViewStyles.match(/\.room-view-tabs\s+\.window-tab\.active\s*\{([^}]*)\}/)
  assert.ok(viewTabActiveRule, "room-view-styles defines .room-view-tabs .window-tab.active")
  assert.doesNotMatch(viewTabActiveRule[1]!, /border-bottom-color\s*:/, ".room-view-tabs .window-tab.active must not paint a bottom line")
})

test("row 3291: Room multi-open exception marks open parts ONLY when more than one part is open", () => {
  // Single open main view -> no line.
  assert.deepEqual([...roomMultiOpenViews({ main: "agents", groups: [], fullScreen: false })], [])
  // Single fullscreen secondary view -> no line.
  assert.deepEqual(
    [...roomMultiOpenViews({ main: "agents", groups: [{ ids: ["browser"], active: "browser" }], fullScreen: true })],
    [],
  )
  // Two open parts side by side (Agents + Browser) -> BOTH carry the line.
  assert.deepEqual(
    [...roomMultiOpenViews({ main: "agents", groups: [{ ids: ["browser"], active: "browser" }], fullScreen: false })].sort(),
    ["agents", "browser"],
  )
  // Three open parts (Agents + Browser + Collaborators) -> ALL carry the line.
  assert.deepEqual(
    [...roomMultiOpenViews({ main: "agents", groups: [{ ids: ["browser", "collaborators"], active: "collaborators" }], fullScreen: false })].sort(),
    ["agents", "browser", "collaborators"],
  )
  // Two fullscreen secondary tiles -> BOTH carry the line.
  assert.deepEqual(
    [...roomMultiOpenViews({ main: "agents", groups: [{ ids: ["browser"], active: "browser" }, { ids: ["files"], active: "files" }], fullScreen: true })].sort(),
    ["browser", "files"],
  )
})

test("row 3291 (real Chrome, light & dark): marked rows/tabs have filled background with zero left line, focus ring stays, and Room .view-visible toggles with 0 px horizontal shift", async t => {
  const browser = await chrome(t)
  if (!browser) return

  const themes = [
    themeById("original"),
    themeById("neutral"),
    themeById("catppuccin-mocha"),
    themeById("tokyonight"),
  ]
  for (const theme of themes) {
    const decls = themeDeclarations(theme).map(([k, v]) => `--${k}: ${v};`).join(" ")
    const page = await browser.newPage({ viewport: { width: 1024, height: 640 }, colorScheme: theme.base === "dark" ? "dark" : "light" })
    try {
      await page.setContent(`<!doctype html><html data-theme="${theme.base}"><head><style>
        :root { ${tokenDeclarations()} ${decls} }
        ${terminalOsStyles}
        ${roomViewStyles}
        ${materialStyles}
      </style></head><body>
        <div class="terminal-os" data-look="${theme.id}">
          <div class="shell variant-a">
            <div class="window-header"><div class="window-tabs">
              <div class="window-tab active" id="tab-active"><button type="button" class="window-tab-main">Room 1</button></div>
              <div class="window-tab" id="tab-idle"><button type="button" class="window-tab-main">Room 2</button></div>
            </div></div>
            <div class="agents-panel"><button type="button" class="inner-list-row nav-row nav-row-compact room-agent-row agents-row active" id="agent-active">lead</button></div>
            <nav class="inner-panel-tabs">
              <button type="button" class="nav-row nav-row-primary active" id="room-agents"><span id="room-agents-label">Agents</span></button>
              <button type="button" class="nav-row nav-row-primary" id="room-browser"><span>Browser</span></button>
            </nav>
            <div class="room-view-tabs">
              <div class="window-tab active" id="terminal-tab-active"><button type="button" class="window-tab-main">Terminal</button></div>
            </div>
            <div class="agent-work-item" data-work-choice="true" id="work-choice">Approve command</div>
          </div>
        </div>
      </body></html>`)

      const before = await page.evaluate(() => {
        const inspect = (id: string) => {
          const el = document.getElementById(id)!
          const cs = getComputedStyle(el)
          return {
            bg: cs.backgroundColor,
            borderLeftW: parseFloat(cs.borderLeftWidth) || 0,
            borderBottomW: parseFloat(cs.borderBottomWidth) || 0,
            boxShadow: cs.boxShadow,
          }
        }
        const label = document.getElementById("room-agents-label")!
        return {
          tabActive: inspect("tab-active"),
          tabIdle: inspect("tab-idle"),
          terminalTabActive: inspect("terminal-tab-active"),
          agentActive: inspect("agent-active"),
          roomAgents: inspect("room-agents"),
          workChoice: inspect("work-choice"),
          labelLeftBefore: label.getBoundingClientRect().left,
        }
      })

      for (const [name, sample] of [
        ["tab-active", before.tabActive],
        ["terminal-tab-active", before.terminalTabActive],
        ["agent-active", before.agentActive],
        ["room-agents (1 open)", before.roomAgents],
      ] as const) {
        assert.equal(sample.boxShadow, "none", `${theme.id} ${name}: no left inset box-shadow`)
        assert.notEqual(sample.bg, "rgba(0, 0, 0, 0)", `${theme.id} ${name}: filled background must be visible`)
      }
      assert.equal(before.terminalTabActive.borderBottomW, 0, `${theme.id} terminal-tab-active: no bottom border line`)
      assert.equal(before.terminalTabActive.bg, before.tabActive.bg, `${theme.id} terminal-tab-active: same fill as window tab`)
      assert.doesNotMatch(
        before.workChoice.boxShadow,
        /(?:[1-9]\d*(?:\.\d+)?px\s+0px\s+0px\s+0px\s+inset|inset\s+[1-9]\d*(?:\.\d+)?px\s+0px)/i,
        `${theme.id} work-choice: no horizontal left inset bar`,
      )
      assert.notEqual(before.workChoice.bg, before.tabActive.bg, `${theme.id} work-choice: keeps its own card surface, not grey marked fill`)
      assert.equal(before.workChoice.borderLeftW, 0, `${theme.id} work-choice: no border-left`)
      assert.notEqual(before.tabActive.bg, before.tabIdle.bg, `${theme.id} active tab background differs from inactive tab`)

      // Toggle Room multi-open (.view-visible) on BOTH open parts -> inset shadow appears with 0.00 px horizontal shift!
      const afterMulti = await page.evaluate(() => {
        const a = document.getElementById("room-agents")!
        const b = document.getElementById("room-browser")!
        a.classList.add("view-visible")
        b.classList.add("view-visible")
        const label = document.getElementById("room-agents-label")!
        return {
          aShadow: getComputedStyle(a).boxShadow,
          bShadow: getComputedStyle(b).boxShadow,
          aBorderLeft: parseFloat(getComputedStyle(a).borderLeftWidth) || 0,
          labelLeftAfter: label.getBoundingClientRect().left,
        }
      })
      assert.match(afterMulti.aShadow, /inset/, `${theme.id}: .view-visible paints inset left line on open part 1`)
      assert.match(afterMulti.bShadow, /inset/, `${theme.id}: .view-visible paints inset left line on open part 2`)
      assert.equal(afterMulti.aBorderLeft, 0, `${theme.id}: .view-visible uses 0px border-left`)
      assert.equal(afterMulti.labelLeftAfter, before.labelLeftBefore, `${theme.id}: toggling .view-visible causes 0.00 px horizontal jump`)

      // Keyboard focus ring remains visible on marked entry
      await page.keyboard.press("Tab")
      await page.evaluate(() => { document.getElementById("room-agents")!.focus() })
      const focusRing = await page.evaluate(() => {
        const cs = getComputedStyle(document.getElementById("room-agents")!)
        return { style: cs.outlineStyle, width: parseFloat(cs.outlineWidth) || 0 }
      })
      assert.equal(focusRing.style, "solid", `${theme.id}: keyboard focus ring stays solid`)
      assert.ok(focusRing.width >= 2, `${theme.id}: keyboard focus ring width >= 2px`)
    } finally {
      await page.close()
    }
  }
})

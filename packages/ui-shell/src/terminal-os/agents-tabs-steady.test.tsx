// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { agentsPanelStyles } from "./agents-panel/agents-panel-styles.js"
import { TabArrangementPopover } from "./tab-arrangement-popover.js"
import { tabArrangementStyles } from "./tab-arrangement-styles.js"
import type { WindowFrame } from "@chariox/terminal-os-model"

const twoTabFrame: WindowFrame = {
  id: "w-1",
  kind: "room",
  title: "Room 1",
  x: 40,
  y: 40,
  width: 720,
  height: 520,
  activeTabId: "tab-1",
  tabs: [
    { id: "tab-1", kind: "room", title: "Room 1", room: { kernelId: "k1" as never, sessionId: "s1" } },
    { id: "tab-2", kind: "feature", title: "Settings", feature: { id: "settings" } },
  ],
} as unknown as WindowFrame

test("TabArrangementPopover matches arrangement-start height to arrangement-board and remounts start view on Single tab", async t => {
  const startMatch = tabArrangementStyles.match(/\.terminal-os \.arrangement-start\s*\{([^}]*)\}/)
  const boardMatch = tabArrangementStyles.match(/\.terminal-os \.arrangement-board\s*\{([^}]*)\}/)
  assert.ok(startMatch && boardMatch, "both arrangement-start and arrangement-board rules exist")
  const startMinH = startMatch[1]!.match(/min-height:\s*([^;]+);/)?.[1]?.trim()
  const boardMinH = boardMatch[1]!.match(/min-height:\s*([^;]+);/)?.[1]?.trim()
  assert.ok(startMinH && boardMinH, "both rules declare min-height")
  assert.equal(startMinH, boardMinH, "arrangement-start and arrangement-board share the same min-height so switching presets never shifts the tray or footer")
  const trayMatch = tabArrangementStyles.match(/\.terminal-os \.arrangement-tray\s*\{([^}]*)\}/)
  assert.ok(trayMatch, "arrangement-tray rule exists")
  assert.match(
    trayMatch[1]!,
    /min-height:\s*calc\(var\(--density-row\)\s*\*\s*2\s*-\s*var\(--density-pad-block\)\s*\/\s*2\s*\+\s*var\(--density-pad-inline\)\s*\*\s*2\s*\+\s*var\(--px\)\);/,
    "arrangement-tray reserves one tray card row height so placing tabs into slots never shrinks the tray",
  )

  const anchor = document.body.appendChild(document.createElement("button"))
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    anchor.remove()
  })

  await act(async () => {
    root.render(<TabArrangementPopover frame={twoTabFrame} anchor={anchor} onApply={() => {}} onClose={() => {}} />)
  })

  const initialStart = host.querySelector(".arrangement-start")
  assert.ok(initialStart, "renders initial arrangement-start prompt")
  assert.equal(initialStart.querySelector("strong")?.textContent, "Choose an arrangement")

  const singleTabBtn = host.querySelector<HTMLButtonElement>('[data-tab-arrangement-preset="freeform"]')
  assert.ok(singleTabBtn, "renders Single tab preset button")
  await act(async () => { singleTabBtn.click() })

  const afterStart = host.querySelector(".arrangement-start")
  assert.ok(afterStart, "renders Single tab arrangement-start view")
  assert.equal(afterStart.querySelector("strong")?.textContent, "Single tab")
  assert.notEqual(afterStart, initialStart, "Single tab mounts its own start view instead of shifting the Choose-an-arrangement node in place")
})

test("Agents panel keeps section counts tabular and reserves one assistant row height for the empty state", () => {
  const countRule = agentsPanelStyles.match(/\.terminal-os :is\(\.agents-section-title,\s*\.agents-section-toggle\)\s*>\s*small\s*\{([^}]*)\}/)
  assert.ok(countRule, "section count small rule exists")
  assert.match(countRule[1]!, /font-variant-numeric:\s*tabular-nums;/, "section count uses tabular-nums so 0->1 never changes width")

  const contentRule = agentsPanelStyles.match(/\.terminal-os \.assistant-menu-row \.room-agent-content\s*\{([^}]*)\}/)
  assert.ok(contentRule, "assistant-menu-row content rule exists")
  assert.match(contentRule[1]!, /grid-auto-rows:\s*var\(--size-20\);/, "assistant row locks each line to --size-20")

  const emptyRule = agentsPanelStyles.match(/\.terminal-os \.agents-assistants-empty\s*\{([^}]*)\}/)
  assert.ok(emptyRule, "agents-assistants-empty rule exists")
  assert.match(
    emptyRule[1]!,
    /min-height:\s*calc\(var\(--size-20\)\s*\*\s*2\s*\+\s*var\(--density-pad-block\)\s*\*\s*1\.5\);/,
    "empty assistants message reserves one assistant row height so Room agents below stays steady when adding or filtering",
  )
  assert.match(
    emptyRule[1]!,
    /margin:\s*calc\(var\(--density-pad-block\)\s*\/\s*2\)\s+var\(--density-pad-inline\)\s+0;/,
    "empty assistants message matches the list top margin",
  )
})

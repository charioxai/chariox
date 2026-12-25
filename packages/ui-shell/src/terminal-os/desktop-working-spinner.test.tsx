// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { AgentRow, AssistantsMenuSection } from "./agents-panel/agents-panel-parts.js"
import { paneStripStyles } from "./pane-strip-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { RoomAgentRows } from "./room-agent-rows.js"

test("row 1823: collapsed Room sidebar and rows without a menu keep desktop working spinners animating", async t => {
  assert.match(
    paneStripStyles,
    /\.room-agent-item\.has-agent-menu:is\(:hover, :focus-within, \.menu-open\)\s+\.room-agent-state\s*\{\s*visibility:\s*hidden;\s*\}/,
    "only rows with a menu trigger should hide .room-agent-state on hover/focus",
  )
  assert.match(
    paneStripStyles,
    /\.room-agent-item\.has-agent-menu:is\(:hover, :focus-within, \.menu-open\)\s+\.room-agent-state\s+\.agent-dot\s*\{\s*animation-play-state:\s*paused;\s*\}/,
    "only rows whose spinner is hidden by a menu trigger should pause .agent-dot",
  )
  assert.match(
    paneStripStyles,
    /\.inner-panel-collapsed\s+\.room-agent-item\.has-agent-menu:is\(:hover, :focus-within, \.menu-open\)\s+\.room-agent-state\s+\.agent-dot\s*\{\s*animation-play-state:\s*running;\s*\}/,
    "collapsed Room sidebar keeps .room-agent-state visible and must resume animation-play-state: running",
  )
  assert.match(
    prototypeStyles,
    /\.agent-dot\.working\s*\{[^}]*display:\s*inline-block;[^}]*animation:\s*room-card-spin\s+calc\(var\(--ms\) \* 720\)\s+linear\s+infinite;/,
    "desktop .agent-dot.working must be inline-block so CSS transform rotation always animates",
  )
  assert.match(
    prototypeStyles,
    /\.room-card-state\.working\s*\{[^}]*display:\s*inline-block;[^}]*will-change:\s*transform;[^}]*animation:\s*room-card-spin\s+calc\(var\(--ms\) \* 720\)\s+linear\s+infinite;/,
    "desktop .room-card-state.working must be inline-block and compositor-promoted so CSS transform rotation always animates",
  )
  assert.match(
    prototypeStyles,
    /\.room-agent-summary-item\.zero\s+\.room-card-state\.working\s*\{[^}]*animation:\s*none;\s*will-change:\s*auto;/,
    "desktop zero working counter disables animation and drops compositor layer",
  )
  assert.match(
    phoneShellStyles,
    /\.terminal-os \.room-agent-summary-item\.zero \.room-card-state\.working,\s*\.terminal-os \.phone-switcher-totals \.zero \.room-card-state\.working\s*\{[^}]*animation:\s*none;\s*will-change:\s*auto;/,
    "phone zero working counter in both dock and switcher disables animation and drops compositor layer",
  )

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  await act(async () => {
    root.render(
      <div>
        <AssistantsMenuSection
          rows={[{
            id: "asst-1",
            kernel_id: "k1" as never,
            machine: "Laptop",
            unreachable: false,
            session_id: "s-assist",
            agent_id: "a-assist",
            name: "Helper",
            provider: "claude",
            model: "claude-sonnet",
            account_profile: "default",
            status: "working",
            is_default: true,
            last_active_ms: Date.now(),
          }]}
          totalCount={1}
          machineLabel="All"
          machineFiltered={false}
          machineMenuOpen={false}
          selectedKey={null}
          emptyText={null}
        />
        <AgentRow
          row={{
            kernel_id: "k1" as never,
            machine: "Laptop",
            unreachable: false,
            room_id: "r1",
            room_name: "Build",
            agent_id: "a1",
            name: "Worker",
            provider: "codex",
            status: "working",
            last_active_ms: Date.now(),
            project: null,
            worktree: null,
            waiting_on: null,
          } as never}
          where={{ machine: "Laptop", project: null, room: "Build" }}
          chip={true}
          active={true}
          menuOpen={false}
        />
        <div className="inner-panel-collapsed">
          <RoomAgentRows
            navigator={{} as never}
            kernelId={"k1" as never}
            roomId="r1"
            agents={[
              { id: "a1", name: "Worker", provider: "codex", status: "working", banners: [] } as never,
              { id: "a2", name: "", provider: "codex", status: "working", banners: [] } as never,
            ]}
            listed={new Map()}
            remote={() => null}
            transcripts={{}}
            selected="a1"
            deskActive={true}
            collapsed={true}
            reveal={() => {}}
          />
        </div>
      </div>,
    )
  })

  const assistantItem = host.querySelector("[data-assistants-section] .room-agent-item")!
  assert.ok(assistantItem, "assistant row renders")
  assert.equal(assistantItem.classList.contains("has-agent-menu"), false, "assistant rows have no ⋮ trigger and must not pause or hide their working spinner")
  assert.ok(assistantItem.querySelector(".agent-dot.working"), "assistant working spinner renders")

  const panelAgentItem = host.querySelector(".agents-item")!
  assert.equal(panelAgentItem.classList.contains("has-agent-menu"), true, "Agents panel Room rows with ⋮ trigger keep has-agent-menu")

  const collapsedNamed = host.querySelector(".inner-panel-collapsed [data-room-agent='a1']")!.closest(".room-agent-item")!
  assert.equal(collapsedNamed.classList.contains("has-agent-menu"), true, "named Room row keeps has-agent-menu for expanded sidebar")
  const collapsedPending = host.querySelector(".inner-panel-collapsed [data-room-agent='a2']")!.closest(".room-agent-item")!
  assert.equal(collapsedPending.classList.contains("has-agent-menu"), false, "unnamed pending Room row has no ⋮ trigger")
})

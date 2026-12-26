// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2260: When an agent row has no worktree, put its machine/room route and provider icon on the same secondary line instead of leaving an empty middle line.
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { PersonAgentRow } from "@chariox/terminal-domain"
import { AgentRow } from "./agents-panel-parts.js"

const baseRow: PersonAgentRow = {
  kernel_id: "k1" as PersonAgentRow["kernel_id"],
  machine: "studio",
  room_id: "r1",
  room_name: "Release",
  agent_id: "a1",
  name: "Worker",
  status: "idle",
  provider: "claude",
  project: null,
  worktree: null,
  last_active_ms: null,
  unreachable: false,
  waiting_on: null,
} as unknown as PersonAgentRow

const where = { machine: "studio", project: null, room: "Release" }

async function renderRows(t: test.TestContext, ui: React.ReactNode) {
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })
  await act(async () => root.render(ui))
  return host
}

test("row 2260: absent worktree places machine/room route inline with provider icon on one secondary line", async t => {
  const host = await renderRows(t, <AgentRow row={baseRow} where={where} chip active={false} menuOpen={false} />)
  const content = host.querySelector<HTMLElement>(".room-agent-content")!
  const secondary = content.querySelector<HTMLElement>(".room-agent-secondary")!
  const route = content.querySelector<HTMLElement>(".room-agent-route")!
  const provider = secondary.querySelector<HTMLElement>(".room-agent-provider")!

  assert.ok(route, "route renders when chip is true")
  assert.ok(provider, "provider icon renders")
  assert.equal(secondary.contains(route), true, "route must sit inside .room-agent-secondary alongside provider icon when worktree is absent")
  assert.equal(content.children.length, 2, "agent row without worktree must have 2 lines (primary + secondary), not an empty middle line")
  assert.equal(secondary.dataset.empty, undefined)
})

test("row 2260: present worktree keeps worktree on secondary line and route on its own third line", async t => {
  const withTree = { ...baseRow, worktree: { kind: "branch" as const, label: "main" } }
  const host = await renderRows(t, <AgentRow row={withTree} where={where} chip active={false} menuOpen={false} />)
  const content = host.querySelector<HTMLElement>(".room-agent-content")!
  const secondary = content.querySelector<HTMLElement>(".room-agent-secondary")!
  const route = content.querySelector<HTMLElement>(".room-agent-route")!

  assert.equal(secondary.contains(route), false, "route stays on its own line when worktree occupies secondary")
  assert.ok(secondary.querySelector(".room-agent-worktree"))
  assert.equal(content.children.length, 3)
})

test("row 2260: absent worktree with unknown provider keeps inline route visible when chip is true, and marks data-empty when chip is false", async t => {
  const unknown = { ...baseRow, provider: "unknown-provider" }
  const host = await renderRows(t, (
    <>
      <AgentRow row={unknown} where={where} chip active={false} menuOpen={false} />
      <AgentRow row={{ ...unknown, agent_id: "a2" }} where={where} chip={false} active={false} menuOpen={false} />
    </>
  ))
  const secondaries = [...host.querySelectorAll<HTMLElement>(".room-agent-secondary")]
  assert.equal(secondaries.length, 2)
  assert.equal(secondaries[0]!.contains(secondaries[0]!.querySelector(".room-agent-route")), true)
  assert.equal(secondaries[0]!.dataset.noProvider, "true")
  assert.equal(secondaries[0]!.dataset.empty, undefined, "secondary holding inline route must not be marked data-empty")
  assert.equal(secondaries[1]!.dataset.empty, "true", "secondary with no worktree, no route, and no provider icon stays data-empty=true")
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import {
  advanceConnectivity, applyDirectory, applyLinkStatus, applyAgentsSnapshot, applyRoomsSnapshot,
  kernelConnectivity, navigatorOutline, noAgents, noKernels, noRooms,
  personAgents, personAssistantRows,
  type KernelId,
} from "@chariox/terminal-domain"
import { AgentRow, AssistantsMenuSection, rowPlace } from "./agents-panel/agents-panel-parts.js"
import { KernelStatusOf } from "./kernel-status.js"
import { prototypeStyles } from "./prototype-styles.js"

const mac = "kernel-mac" as KernelId
const b3 = "kernel-b3" as KernelId
const now = 10_000_000

function makeSnapshot(roomId: string, title: string, agentId: string, alias: string) {
  return {
    sessions: [{
      session_id: roomId,
      alias,
      title,
      project_id: null,
      workspace_root: "/tmp/ws",
      created_at_ms: now,
      agents: [{ agent_id: agentId, alias, provider: "codex", state: "idle", created_at_ms: now }],
    }],
    projects: [],
    assistants: [],
  } as unknown as Parameters<typeof applyRoomsSnapshot>[2]
}

test("Row 2363: Assistants and Room agents share the one kernelConnectivity source with Machine menu/Settings/Notices when reconnecting", async () => {
  const dom = new JSDOM("<!doctype html><html><body></body></html>", { pretendToBeVisual: true })
  const restore = new Map<string, PropertyDescriptor | undefined>()
  for (const [key, value] of Object.entries({
    window: dom.window,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    Node: dom.window.Node,
    IS_REACT_ACT_ENVIRONMENT: true,
  })) {
    restore.set(key, Object.getOwnPropertyDescriptor(globalThis, key))
    Object.defineProperty(globalThis, key, { configurable: true, writable: true, value })
  }

  const host = dom.window.document.createElement("div")
  dom.window.document.body.append(host)
  const { createRoot } = await import("react-dom/client")
  const root = createRoot(host)

  try {
    let kernels = applyDirectory(noKernels, [
      { kernelId: mac, displayName: "mac-alpha", machineId: "m-alpha", machineName: "mac-alpha", presence: "online", lastSeenAt: now, heartbeatAt: now, source: "relay" } as never,
      { kernelId: b3, displayName: "mac-beta", machineId: "m-beta", machineName: "mac-beta", presence: "online", lastSeenAt: now, heartbeatAt: now, source: "relay" } as never,
    ], now)
    kernels = applyLinkStatus(kernels, mac, { state: "ready", protocol: 1100 }, now)
    kernels = applyLinkStatus(kernels, b3, { state: "ready", protocol: 1100 }, now)
    // K2 drops into Reconnecting (long before the 60s offline timeout).
    kernels = applyLinkStatus(kernels, b3, { state: "reconnecting", reason: "connection lost" }, now + 5_000)
    kernels = advanceConnectivity(kernels, now + 15_000)
    assert.equal(kernelConnectivity(kernels.byId[b3]!).state, "reconnecting")

    const rooms = applyRoomsSnapshot(applyRoomsSnapshot(noRooms, mac, makeSnapshot("r1", "room_alpha", "a1", "agent-1")), b3, makeSnapshot("r2", "room_beta", "a2", "agent-2"))
    const agents = applyAgentsSnapshot(applyAgentsSnapshot(noAgents, mac, makeSnapshot("r1", "room_alpha", "a1", "agent-1")), b3, makeSnapshot("r2", "room_beta", "a2", "agent-2"))
    const outline = navigatorOutline(kernels, rooms, agents)
    const { rows: agentRows } = personAgents({ outline, kernels, inboxes: new Map() })
    const assistantRows = personAssistantRows({
      [mac]: [{ assistant_id: "asst-1", name: "Alpha Assistant", provider: "codex", is_default: true, thread: { session_id: "s1", agent_id: "a1" }, created_at_ms: now }],
      [b3]: [{ assistant_id: "asst-2", name: "Beta Assistant", provider: "codex", is_default: true, thread: { session_id: "s2", agent_id: "a2" }, created_at_ms: now }],
    }, kernels)

    const b3Agent = agentRows.find(r => r.kernel_id === b3)!
    const macAgent = agentRows.find(r => r.kernel_id === mac)!

    await act(async () => {
      root.render(
        <div>
          <div data-surface="menu-k2"><KernelStatusOf kernels={kernels} id={b3} name="mac-beta" /></div>
          <div data-surface="assistants">
            <AssistantsMenuSection rows={assistantRows} totalCount={assistantRows.length} machineLabel="All" machineFiltered={false} machineMenuOpen={false} selectedKey={null} emptyText={null} now={now + 5_000} />
          </div>
          <div data-surface="room-agent-k1">
            <AgentRow row={macAgent} where={rowPlace({ machine: true, project: false, room: true }, macAgent)} chip={true} active={false} menuOpen={false} now={now + 5_000} />
          </div>
          <div data-surface="room-agent-k2">
            <AgentRow row={b3Agent} where={rowPlace({ machine: true, project: false, room: true }, b3Agent)} chip={true} active={false} menuOpen={false} now={now + 5_000} />
          </div>
        </div>,
      )
    })

    const menuDot = host.querySelector('[data-surface="menu-k2"] .kernel-status-dot')!
    const asstK2Dot = host.querySelector('[data-assistant="kernel-b3/asst-2"] .kernel-status-dot')!
    const asstK1Dot = host.querySelector('[data-assistant="kernel-mac/asst-1"] .kernel-status-dot')!
    const agentK2Dot = host.querySelector('[data-surface="room-agent-k2"] .kernel-status-dot')!
    const agentK1Dot = host.querySelector('[data-surface="room-agent-k1"] .kernel-status-dot')!

    assert.ok(menuDot.classList.contains("reconnecting"), "menu dot must be reconnecting")
    assert.ok(asstK2Dot.classList.contains("reconnecting") && !asstK2Dot.classList.contains("reachable"), `assistant dot must match menu (got ${asstK2Dot.className})`)
    assert.ok(asstK2Dot.querySelector("svg"), "assistant reconnecting dot must render spinner svg")
    assert.ok(agentK2Dot.classList.contains("reconnecting") && !agentK2Dot.classList.contains("reachable"), `room agent dot must match menu (got ${agentK2Dot.className})`)
    assert.ok(agentK2Dot.querySelector("svg"), "room agent reconnecting dot must render spinner svg")
    assert.ok(asstK1Dot.classList.contains("reachable"), "online K1 assistant stays green")
    assert.ok(agentK1Dot.classList.contains("reachable"), "online K1 room agent stays green")

    assert.ok(
      prototypeStyles.includes(".room-agent-route > span:not(.kernel-status-dot)"),
      "room-agent-route CSS must exclude .kernel-status-dot from overflow:hidden so spinner SVG is not clipped",
    )

    // Unknown/connecting/null connectivity must also never render a green .reachable dot.
    const unknownAsst = { ...assistantRows.find(r => r.kernel_id === b3)!, connectivity: null, unreachable: false }
    const connectingAgent = { ...b3Agent, connectivity: { state: "connecting" as const }, unreachable: false }
    await act(async () => {
      root.render(
        <div>
          <div data-surface="asst-null">
            <AssistantsMenuSection rows={[unknownAsst]} totalCount={1} machineLabel="All" machineFiltered={false} machineMenuOpen={false} selectedKey={null} emptyText={null} now={now + 5_000} />
          </div>
          <div data-surface="agent-connecting">
            <AgentRow row={connectingAgent} where={rowPlace({ machine: true, project: false, room: true }, connectingAgent)} chip={true} active={false} menuOpen={false} now={now + 5_000} />
          </div>
        </div>,
      )
    })
    const nullDot = host.querySelector('[data-surface="asst-null"] .kernel-status-dot')!
    const connDot = host.querySelector('[data-surface="agent-connecting"] .kernel-status-dot')!
    assert.ok(nullDot.classList.contains("checking") && !nullDot.classList.contains("reachable"), `null connectivity must render checking, got ${nullDot.className}`)
    assert.ok(connDot.classList.contains("checking") && !connDot.classList.contains("reachable"), `connecting must render checking, got ${connDot.className}`)
  } finally {
    await act(async () => { root.unmount() })
    for (const [key, desc] of restore) {
      if (desc) Object.defineProperty(globalThis, key, desc)
      else delete (globalThis as Record<string, unknown>)[key]
    }
    dom.window.close()
  }
})

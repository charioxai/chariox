// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { readFileSync } from "node:fs"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, noAgentsPanelFilters, type KernelId, type Navigator, type OutlineKernel, type PersonAgentRow, type RoomSession, type RoomTranscript as Transcript } from "@chariox/terminal-domain"
import { DataProvider } from "./data/data-context.js"
import { RoomTranscript } from "./room-transcript.js"
import { AgentsPanel } from "./agents-panel/agents-panel.js"
import { MachinesWindow } from "./machines/machines-window.js"
import { MachineTerminal } from "./room-terminal.js"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

function makeTurn(index: number): Transcript["turns"][number] {
  const promptSeq = index * 2 + 1
  const replySeq = index * 2 + 2
  const started = 1_700_000_000_000 + index * 10_000
  return {
    turn_id: `turn-${index + 1}`,
    lifecycle: "completed",
    started_at_ms: started,
    completed_at_ms: started + 1000,
    user_prompt: {
      entry_index: promptSeq,
      sequence: promptSeq,
      created_at_ms: started,
      entry: { kind: "user_prompt", text: `Prompt ${index + 1}` },
    },
    entries: [
      {
        entry_index: replySeq,
        sequence: replySeq,
        created_at_ms: started + 500,
        entry: { kind: "assistant_message", text: `Answer ${index + 1}` },
      },
    ],
    blobs: [],
  } as unknown as Transcript["turns"][number]
}

test("wave 3 Room transcript: paints short multi-turn conversation whole on frame 1 without 2-frame shift, while bounding long transcripts", async t => {
  const prevRaf = Object.getOwnPropertyDescriptor(window, "requestAnimationFrame")
  const prevCaf = Object.getOwnPropertyDescriptor(window, "cancelAnimationFrame")
  const pendingRafs: FrameRequestCallback[] = []
  Object.defineProperty(window, "requestAnimationFrame", { configurable: true, value: (cb: FrameRequestCallback) => pendingRafs.push(cb) })
  Object.defineProperty(window, "cancelAnimationFrame", { configurable: true, value: () => {} })
  t.after(() => {
    if (prevRaf) Object.defineProperty(window, "requestAnimationFrame", prevRaf); else Reflect.deleteProperty(window, "requestAnimationFrame")
    if (prevCaf) Object.defineProperty(window, "cancelAnimationFrame", prevCaf); else Reflect.deleteProperty(window, "cancelAnimationFrame")
  })

  const session = {
    kernelId: "k1" as KernelId,
    roomId: "r1",
    readImage: async () => null,
    readVisual: async () => null,
  } as unknown as RoomSession

  // 1) Short 2-turn conversation (~4 parts <= initialParts=12): BOTH turns must paint on frame 1 (no rAF cascade).
  const shortTranscript: Transcript = {
    turns: [makeTurn(0), makeTurn(1)],
    blobs: {},
    blobErrors: {},
    cursor: null,
    partial: false,
    paging: false,
    error: null,
    revision: 1,
  } as unknown as Transcript

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  const host2 = document.body.appendChild(document.createElement("div"))
  const root2 = createRoot(host2)
  try {
    await act(async () => {
      root.render(<RoomTranscript agentId="a1" transcript={shortTranscript} session={session} progressive initialParts={12} />)
    })

    const text = host.textContent ?? ""
    assert.match(text, /Prompt 1/, "turn 1 prompt must paint on frame 1 (no 2-frame shift)")
    assert.match(text, /Answer 1/, "turn 1 answer must paint on frame 1")
    assert.match(text, /Prompt 2/, "turn 2 prompt must paint on frame 1")
    assert.match(text, /Answer 2/, "turn 2 answer must paint on frame 1")
    assert.equal(pendingRafs.length, 0, "short conversation must settle whole on frame 1 with zero follow-up rAF")

    // 2) Long 20-turn conversation (40 parts > initialParts=6): still progressively bounded on frame 1.
    const longTranscript: Transcript = {
      turns: Array.from({ length: 20 }, (_, i) => makeTurn(i)),
      blobs: {},
      blobErrors: {},
      cursor: null,
      partial: false,
      paging: false,
      error: null,
      revision: 2,
    } as unknown as Transcript
    await act(async () => {
      root2.render(<RoomTranscript agentId="a2" transcript={longTranscript} session={session} progressive initialParts={6} />)
    })
    const longText = host2.textContent ?? ""
    assert.match(longText, /Prompt 20/, "newest turn paints on frame 1")
    assert.doesNotMatch(longText, /Prompt 1\b/, "oldest turn stays deferred past initialParts budget")
    assert.ok(pendingRafs.length >= 1, "long transcript schedules follow-up rAF")
  } finally {
    await act(async () => { root.unmount(); root2.unmount() })
    host.remove()
    host2.remove()
  }
})

test("wave 3 AgentsPanel: prewarms Room on pointerenter and pointerdown before click", async t => {
  const warmed: Array<{ kernelId: string; roomId: string; agentId?: string }> = []
  const row: PersonAgentRow = {
    kernel_id: "k1" as KernelId,
    room_id: "room-01",
    room_name: "room-01",
    project_id: "p1",
    project_name: "project-01",
    agent_id: "worker-1-2",
    name: "worker-1-2",
    provider: "dev-stub",
    status: "working",
    hidden: false,
    machine: "box-1",
    unreachable: false,
    last_active_ms: Date.now() - 10_000,
    worktree: null,
  } as unknown as PersonAgentRow
  const store = createDataStore({ principal: "p1", persistence: null })
  const emptyDeletes: readonly string[] = []
  const emptyKernels = { byId: {}, order: [] }
  const navigator = {
    data: store,
    kernels: { subscribe: () => () => {}, get: () => emptyKernels },
    prompts: { pendingDeletes: { subscribe: () => () => {}, get: () => emptyDeletes } },
    subscribeUsage: () => () => {},
  } as unknown as Navigator
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => {
    root.render(
      <DataProvider store={store}>
      <AgentsPanel
        navigator={navigator}
        agents={{
          rows: [row],
          totals: { working: 1, waiting: 0, blocked: 0, done: 0, idle: 0 },
          groups: {
            machines: [{ id: "k1" as KernelId, name: "box-1" }],
            projects: [{ kernel_id: "k1" as KernelId, id: "p1", name: "project-01" }],
            rooms: [{ kernel_id: "k1" as KernelId, room_id: "room-01", name: "room-01", project_id: "p1" }],
          },
        }}
        place={{ pinned: true, width: "compact", close: () => {}, setPinned: () => {}, setWidth: () => {} }}
        choices={{ filters: noAgentsPanelFilters, group: "room" } as never}
        change={() => {}}
        search=""
        onSearch={() => {}}
        selected={null}
        takeFocus={false}
        startButton={() => null}
        onOpen={() => {}}
        onWarmRoom={(kernelId, roomId, agentId) => warmed.push({ kernelId, roomId, ...(agentId ? { agentId } : {}) })}
        changeRoom={async () => true}
        onSeeArchive={() => {}}
        favoriteRooms={[]}
        toggleFavorite={() => {}}
        pinnedProjects={[]}
        toggleProjectPin={() => {}}
      />
      </DataProvider>,
    )
  })
  const btn = host.querySelector<HTMLButtonElement>(".room-agent-row")
  assert.ok(btn !== null, "agent row renders")
  await act(async () => {
    btn!.dispatchEvent(new window.Event("pointerenter", { bubbles: true }))
    btn!.dispatchEvent(new window.Event("pointerdown", { bubbles: true }))
  })
  assert.ok(warmed.some(w => w.kernelId === "k1" && w.roomId === "room-01" && w.agentId === "worker-1-2"), `expected warmRoom for worker-1-2; got ${JSON.stringify(warmed)}`)
})

test("wave 3 Terminal wide-normal: idle load warms room-terminal chunk and cold MachineTerminal paints opening tab slot on frame 1", async t => {
  const chunkSource = readFileSync(new URL("../../src/terminal-os/programs/program-windows-chunk.tsx", import.meta.url), "utf8")
  assert.match(chunkSource, /useIdleWindowsLoad[\s\S]*roomTerminalChunk\.load\(\)/, "useIdleWindowsLoad preloads room-terminal chunk")

  const prevMatchMedia = Object.getOwnPropertyDescriptor(window, "matchMedia")
  Object.defineProperty(window, "matchMedia", { configurable: true, value: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }) })
  t.after(() => { if (prevMatchMedia) Object.defineProperty(window, "matchMedia", prevMatchMedia); else Reflect.deleteProperty(window, "matchMedia") })

  const store = createDataStore({ principal: "p1", persistence: null })
  const kernelsState = {
    byId: { k1: { id: "k1", link: { state: "ready", protocol: 1055 }, availability: { machineUp: true, state: "connected" }, connectivity: { state: "connected" } } },
    order: ["k1"],
  }
  const navigator = {
    data: store,
    kernels: { subscribe: () => () => {}, get: () => kernelsState },
  } as unknown as Navigator
  const hostApi: RoomBrowserHost = { open: () => ({ client: new Promise(() => {}), close: async () => {} }) }
  const kernel = { id: "k1" as KernelId, name: "box-1", availability: { machineUp: true, state: "connected" }, connectivity: { state: "connected" } } as unknown as OutlineKernel
  const container = document.body.appendChild(document.createElement("div"))
  const root = createRoot(container)
  t.after(async () => { await act(async () => root.unmount()); container.remove() })

  await act(async () => {
    root.render(<MachineTerminal navigator={navigator} host={hostApi} selected={kernel} kernels={[kernel]} visible />)
  })
  assert.equal(container.querySelector(".room-view-tabs [data-opening-tab]") !== null, true, "cold desktop Terminal paints opening tab slot on frame 1 so tab bar does not shift")
})

test("wave 3 Machines 390 (row 2671): compact phone machine row shows status dot, state, detail, and chevron (not bare name)", async t => {
  const prevMatchMedia = Object.getOwnPropertyDescriptor(window, "matchMedia")
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    value: (query: string) => ({ matches: query.includes("max-width: 700px"), addEventListener() {}, removeEventListener() {} }),
  })
  t.after(() => { if (prevMatchMedia) Object.defineProperty(window, "matchMedia", prevMatchMedia); else Reflect.deleteProperty(window, "matchMedia") })

  const store = createDataStore({ principal: "p1", persistence: null })
  const kState = {
    order: ["k1" as KernelId],
    byId: {
      k1: {
        id: "k1" as KernelId,
        name: "box-node-7f32",
        machineId: "m1",
        machineName: "box-node-7f32",
        link: { state: "ready", protocol: 1055 },
        health: { state: "healthy" },
      },
    },
  }
  const machinesState = { phase: "unknown" }
  const navigator = {
    data: store,
    kernels: { subscribe: () => () => {}, get: () => kState },
    machines: { subscribe: () => () => {}, get: () => machinesState },
    subscribeProcesses: () => () => {},
    subscribeDisk: () => () => {},
    subscribeExecs: () => () => {},
  } as unknown as Navigator
  const outline = [{
    id: "k1" as KernelId,
    name: "box-node-7f32",
    machineId: "m1",
    machineName: "box-node-7f32",
    connectivity: { state: "connected" },
    availability: { machineUp: true, state: "connected" },
    projects: [],
  }] as unknown as readonly OutlineKernel[]

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <MachinesWindow navigator={navigator} outline={outline} notify={() => {}} active />
      </DataProvider>,
    )
  })

  const rowBtn = host.querySelector<HTMLButtonElement>("[data-phone-machine-open]")
  assert.equal(rowBtn !== null, true, "phone machine row renders")
  assert.equal(rowBtn!.querySelector(".kernel-status-dot") !== null, true, "phone machine row shows status dot")
  assert.match(rowBtn!.textContent ?? "", /box-node-7f32/, "phone machine row shows machine name")
  assert.match(rowBtn!.textContent ?? "", /Connected/i, "phone machine row shows state label")
  assert.match(rowBtn!.textContent ?? "", /Own/i, "phone machine row shows machine detail")
  assert.equal(rowBtn!.querySelector("svg.icon") !== null, true, "phone machine row shows trailing disclosure chevron")
})

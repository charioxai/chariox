// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { fireEvent } from "@testing-library/react"

import {
  clearProviderRegistry,
  registeredProviders,
  setProviderRegistry,
  type ClientStorage,
  type KernelId,
  type KernelLaunch,
  type NewRoomPicks,
  type ProviderRegistryEntry,
  type RoomSummary,
  type RoomsState,
} from "@chariox/terminal-domain"
import { NewRoom } from "./new-room.js"
import { SelectedMachineContext } from "./selected-machine.js"
import { FakeKernel, id, mount } from "./shell-test-support.js"

const testRegistry: readonly ProviderRegistryEntry[] = [
  {
    id: "claude",
    display_name: "Claude",
    backends: [{ id: "claude-p", label: "Claude" }],
    hosts_third_party_models: false,
  },
]

const model = (id: string, variants: string[] = []) => [id, { id, name: id, status: "active", variants: Object.fromEntries(variants.map(variant => [variant, {}])) }] as const
const account = (provider: string, profile_id: string, label: string, is_default: boolean, auth_state: "authenticated" | "not_configured") => ({
  owner_user_id: "u", provider, profile_id, label, origin: "default" as const, is_default, auth_state,
})

function makeLaunch(overrides: Partial<KernelLaunch> = {}): KernelLaunch {
  return {
    target: { workspace_id: "/w1", worktree_id: "/w1", directory: "/w1", repository_state: "ready" },
    defaults: { provider: null, model: null, effort: null },
    catalog: {
      catalog: {
        all: [{ id: "claude-p", name: "Claude", models: Object.fromEntries([model("claude-haiku-5-5", ["low"])]) }],
        default: { "claude-p": "claude-haiku-5-5" },
        connected: ["claude-p"],
      },
      accounts: [account("claude", "claude-1", "claude-1", true, "authenticated")],
      revisions: null,
    },
    projects: [
      { id: "p1", name: "Main", kind: "default", workspace_id: "/w1", status: "active" },
      { id: "p2", name: "Docs", kind: "named", workspace_id: "/w2", status: "active" },
    ],
    worktrees: { workspaceId: "/w1", list: [{ path: "/w1", branch: "main", label: null, current: true }], empty: false },
    ...overrides,
  }
}

function makeRoom(overrides: Partial<RoomSummary> & { readonly alias?: string | null; readonly workspaceId?: string | null }): RoomSummary {
  return {
    kernelId: "k1" as KernelId,
    id: "room-existing",
    title: "alpha",
    projectId: "p1",
    status: "idle",
    agentCount: 1,
    agents: [{ id: "agent-1", name: "agent-1" }],
    unreadAgentCount: 0,
    lastActiveMs: 1_797_240_000_000,
    workflows: [],
    ...overrides,
  }
}

async function mountNewRoom(
  t: test.TestContext,
  options: {
    readonly launch?: KernelLaunch
    readonly rooms?: readonly RoomSummary[]
    readonly initialPicks?: NewRoomPicks
    readonly restored?: Parameters<typeof NewRoom>[0]["restored"]
  } = {},
) {
  const previousRegistry = registeredProviders()
  setProviderRegistry(testRegistry)
  t.after(() => {
    if (previousRegistry.length > 0) setProviderRegistry(previousRegistry)
    else clearProviderRegistry()
  })

  const k1Entry = { id: "k1" as KernelId, name: "studio", link: { state: "ready" as const, protocol: 1040 }, availability: { listed: true }, connectivity: { state: "connected" as const } }
  const kState = { byId: { k1: k1Entry }, order: ["k1" as KernelId] }
  const launchState = { byKernel: { k1: options.launch ?? makeLaunch() } }
  const roomsState: RoomsState = {
    k1: { phase: { state: "ready" }, projects: [], rooms: options.rooms ?? [] },
  }
  const readyDir = { state: "ready" as const }
  const fakeNav = {
    kernels: { get: () => kState, subscribe: () => () => {} },
    launch: { get: () => launchState, subscribe: () => () => {} },
    rooms: { get: () => roomsState, subscribe: () => () => {} },
    directoryPhase: { get: () => readyDir, subscribe: () => () => {} },
    prompts: {
      canInviteByLink: false,
      roomName: async () => "w1-2",
      worktrees: async () => ({ list: [{ path: "/w2", branch: "main", label: null, current: true }], empty: false }),
      roomSlices: async () => [],
      collaborators: async () => [],
      workspaceSuggestions: async () => ["/w1", "/w2"],
    },
    warmLaunch: () => {},
    reconnectKernel: () => {},
  } as unknown as Parameters<typeof NewRoom>[0]["navigator"]

  const memStorage: ClientStorage = { read: () => undefined, write: () => ({ saved: true }) }
  const host = document.createElement("div")
  host.className = "terminal-os"
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  let begun = 0
  await act(async () => {
    root.render(
      <SelectedMachineContext.Provider value={{ kernel: { id: "k1" as KernelId, name: "studio", connectivity: { state: "connected" }, availability: { listed: true }, projects: [] } as never, select: () => {} }}>
        <NewRoom
          navigator={fakeNav}
          storage={memStorage}
          principal="person-1"
          preferred={"k1" as KernelId}
          initialPicks={options.initialPicks}
          restored={options.restored ?? null}
          begin={() => { begun += 1 }}
          close={() => {}}
          openAccounts={() => {}}
        />
      </SelectedMachineContext.Provider>,
    )
    await new Promise(resolve => setTimeout(resolve, 0))
  })

  return { host, get begun() { return begun } }
}

const settle = async (ticks = 4) => {
  for (let i = 0; i < ticks; i += 1) {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  }
}

test("row 3027: typing a Room name already used in the same workspace marks the Room name row inline while typing with no separate notice", async t => {
  const mounted = await mountNewRoom(t, {
    rooms: [
      makeRoom({ id: "r-1", title: "my_room", alias: "my_room", workspaceId: "/w1" }),
      makeRoom({ id: "r-2", title: "other_ws", alias: "other_ws", workspaceId: "/w2" }),
    ],
  })

  const aliasRow = () => document.querySelector<HTMLElement>('.new-room-popup [data-row="alias"]')!
  const createBtn = () => document.querySelector<HTMLButtonElement>(".new-room-popup .create-room-button")!

  await act(async () => { aliasRow().click() })
  const input = () => aliasRow().querySelector<HTMLInputElement>("input")!

  // Case-insensitive + space-to-underscore normalization matches kernel `normalize_session_alias`.
  await act(async () => { fireEvent.change(input(), { target: { value: "My Room" } }) })
  assert.equal(aliasRow().getAttribute("data-invalid"), "true", "Room name row must be marked invalid while typing a taken name")
  const errorEl = aliasRow().querySelector<HTMLElement>('[data-row-error="alias"]')
  assert.ok(errorEl, "Room name row itself shows the inline error")
  assert.match(errorEl.textContent ?? "", /already used/i)
  assert.equal(input().getAttribute("aria-invalid"), "true")
  assert.equal(createBtn().disabled, true, "Create Room must be disabled while Room name conflicts")
  assert.ok(document.querySelector('.new-room-popup [data-new-room-status="unready"]') === null, "no separate unready notice below the form")
  assert.ok(document.querySelector(".new-room-popup .machine-setup-error") === null, "no separate error banner below the form")

  // Invalid characters show inline validation on the Room name row while typing.
  await act(async () => { fireEvent.change(input(), { target: { value: "bad/name!" } }) })
  assert.equal(aliasRow().getAttribute("data-invalid"), "true")
  assert.match(aliasRow().querySelector('[data-row-error="alias"]')?.textContent ?? "", /letters, numbers/i)
  assert.equal(createBtn().disabled, true)

  // A name used only in another workspace (/w2) is allowed in /w1.
  await act(async () => { fireEvent.change(input(), { target: { value: "other_ws" } }) })
  assert.equal(aliasRow().getAttribute("data-invalid"), null, "name taken in another workspace is valid in /w1")
  assert.ok(aliasRow().querySelector('[data-row-error="alias"]') === null)
  assert.equal(createBtn().disabled, false)

  await act(async () => { createBtn().click() })
  assert.equal(mounted.begun, 1)
})

test("row 3027: machine refusal on CreateSession marks the Room name row when reopened and clears when edited, with no separate notice", async t => {
  const kernel = new FakeKernel(id("k1"))
  const origSend = kernel.send.bind(kernel)
  kernel.send = (async <T,>(request: Record<string, unknown>): Promise<T> => {
    if ("CreateSession" in request) {
      throw Object.assign(
        new Error("session alias `release` is already in use by session `room-9` in workspace `/work/studio`; choose another alias or use that session"),
        { code: "session_alias_conflict" },
      )
    }
    return origSend<T>(request)
  }) as FakeKernel["send"]

  const shell = await mount(t, { kernels: [kernel] })
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await settle(4)

  // Open New Room popup via the Agents panel "+ New Room" button.
  await shell.click("[data-dock-start]")
  await settle(2)
  const newRoomTrigger = shell.doc.querySelector<HTMLButtonElement>(".agents-new-room")!
  assert.ok(newRoomTrigger, "New Room trigger exists in Agents panel")
  await act(async () => { newRoomTrigger.click() })
  await settle(4)

  const aliasRow = () => shell.doc.querySelector<HTMLElement>('.new-room-popup [data-row="alias"]')!
  assert.ok(aliasRow(), "New Room popup opened with Room name row")
  await act(async () => { aliasRow().click() })
  await act(async () => {
    const input = aliasRow().querySelector<HTMLInputElement>("input")!
    fireEvent.change(input, { target: { value: "release" } })
    fireEvent.keyDown(input, { key: "Enter" })
  })
  await settle(2)

  // Submit Create Room -> kernel refuses with session_alias_conflict.
  const createBtn = shell.doc.querySelector<HTMLButtonElement>(".new-room-popup .create-room-button")!
  assert.equal(createBtn.disabled, false)
  await act(async () => { createBtn.click() })
  await settle(6)

  // Dialog reopens with the alias row marked invalid and no separate banner/toast.
  assert.ok(shell.doc.querySelector(".new-room-popup"), "New Room dialog reopens after refusal")
  assert.equal(aliasRow().getAttribute("data-invalid"), "true", "reopened alias row is marked invalid")
  const errText = aliasRow().querySelector('[data-row-error="alias"]')?.textContent ?? ""
  assert.match(errText, /already used/i, "alias row explains the duplicate-name refusal in plain words")
  assert.doesNotMatch(errText, /session_id|room-9|session alias/i, "no raw kernel jargon shown")
  assert.ok(shell.doc.querySelector(".new-room-popup .machine-setup-error") === null, "no separate notice below the form")
  assert.equal(shell.doc.querySelector('[role="alert"][data-row-error="alias"]')?.textContent, errText)

  // Editing the Room name clears the refusal immediately.
  await act(async () => { aliasRow().click() })
  await act(async () => {
    const input = aliasRow().querySelector<HTMLInputElement>("input")!
    fireEvent.change(input, { target: { value: "release-2" } })
  })
  assert.equal(aliasRow().getAttribute("data-invalid"), null, "editing the refused row clears its refusal")
  assert.ok(aliasRow().querySelector('[data-row-error="alias"]') === null)
})

test("row 3027: machine refusal on workspace marks the Workspace row itself and clears when changed", async t => {
  const kernel = new FakeKernel(id("k1"))
  const origSend = kernel.send.bind(kernel)
  kernel.send = (async <T,>(request: Record<string, unknown>): Promise<T> => {
    if ("CreateSession" in request) {
      throw Object.assign(
        new Error("workspace `/work/studio` is currently claimed by another setup"),
        { code: "workspace_claim_conflict" },
      )
    }
    return origSend<T>(request)
  }) as FakeKernel["send"]

  const shell = await mount(t, { kernels: [kernel] })
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await settle(4)

  await shell.click("[data-dock-start]")
  await settle(2)
  const newRoomTrigger = shell.doc.querySelector<HTMLButtonElement>(".agents-new-room")!
  assert.ok(newRoomTrigger, "New Room trigger exists in Agents panel")
  await act(async () => { newRoomTrigger.click() })
  await settle(4)

  await act(async () => { shell.doc.querySelector<HTMLButtonElement>(".new-room-popup .create-room-button")!.click() })
  await settle(6)

  const wsRow = () => shell.doc.querySelector<HTMLElement>('.new-room-popup [data-row="workspace"]')!
  assert.equal(wsRow().getAttribute("data-invalid"), "true", "workspace refusal marks the Workspace row")
  assert.ok(wsRow().querySelector('[data-row-error="workspace"]'), "Workspace row carries the inline error")
  assert.equal(shell.doc.querySelector('.new-room-popup [data-row="alias"]')?.getAttribute("data-invalid"), null, "unrelated rows stay unmarked")
  assert.ok(shell.doc.querySelector(".new-room-popup .machine-setup-error") === null, "no separate banner")

  // Editing Workspace clears the workspace refusal.
  await act(async () => { wsRow().click() })
  await act(async () => {
    const input = wsRow().querySelector<HTMLInputElement>("input")!
    fireEvent.change(input, { target: { value: "/work/docs" } })
  })
  assert.equal(wsRow().getAttribute("data-invalid"), null, "editing Workspace clears the workspace refusal")
})

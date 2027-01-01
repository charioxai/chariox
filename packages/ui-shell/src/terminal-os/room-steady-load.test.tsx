// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Keep Room footer project steady across the creating -> live handoff and reserve .room-agent-secondary height.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createStore } from "@chariox/terminal-domain"
import { CarryProvider } from "./carry-state.js"
import { paneStripStyles } from "./pane-strip-styles.js"
import { PasskeyContext } from "./passkey-context.js"
import * as promptNewRoomActions from "./prompt-new-room-actions.js"
import { prototypeStyles } from "./prototype-styles.js"
import { RoomWindow } from "./room-window.js"

const agent = (id: string, name: string) => ({
  id, name, provider: "codex", model: "gpt-5", hidden: false, status: "idle" as const, unread: false, banners: [],
})
const none = createStore<readonly never[]>([])
const nothing = createStore<Record<string, never>>({})
const roomState = (title: string, agents: readonly ReturnType<typeof agent>[]) => ({
  phase: "ready", title, viewerOwnsRoom: false, agents,
  transcripts: Object.fromEntries(agents.map(entry => [entry.id, { turns: [], blobErrors: {} }])),
  interactions: [], decisions: [], operationStatuses: [], trees: [], waits: [], sudoWindows: [], setup: [], work: [], roomNotices: [],
})

test("Room footer keeps the chosen project name across the creating -> live handoff until list_rooms catches up", async t => {
  const state = createStore(roomState("user-1", [agent("a1", "coder")]))
  const rooms = createStore<Record<string, { phase: { state: "ready" }; projects: readonly { id: string; name: string }[]; rooms: readonly { id: string; title: string; projectId?: string; workflows: readonly never[] }[] }>>({
    k1: { phase: { state: "ready" }, projects: [{ id: "p-user", name: "user" }, { id: "p-core", name: "core" }], rooms: [] },
  })
  const session = {
    kernelId: "k1", roomId: "r-live-1", state, stops: createStore({ waits: [], wakes: [], prompts: [] }),
    refresh: async () => {}, refreshHistory: async () => {}, showing: () => {},
    followAgents: () => ({ update: () => {}, release: () => {} }), attachment: () => null, markRead: () => {}, close: () => {},
  }
  const navigator = {
    kernels: createStore({ byId: { k1: { id: "k1", name: "Studio", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected" }, serviceTierSupported: false } }, order: ["k1"] }),
    launch: createStore({ byKernel: { k1: { catalog: null, accountCatalogs: {}, agentConfigurations: {}, refreshing: false } } }),
    agents: createStore({ k1: { "r-live-1": state.get().agents } }),
    rooms,
    stops: { turns: none, ends: none, stop: async () => {} },
    prompts: {
      creationIssues: nothing, pending: none, failures: none, settingRefusals: none, queueChanges: none, pendingDeletes: none, pendingSpawns: none, configurationChanges: createStore(null),
      pendingSettings: createStore(new Map()), afterTurn: createStore(new Map()), configurationSnapshot: () => null, withPendingSettings: (_agent: unknown, value: unknown) => value,
      configuration: async () => ({ provider: "codex", model: "gpt-5" }), removedNow: () => false, hiddenNow: (_agent: unknown, reported: boolean) => reported,
    },
    warmLaunch: () => {}, rememberAgentConfiguration: () => {}, openRoom: () => session, openRoomSession: () => session,
    openViewLink: () => ({ status: () => ({ state: "closed", protocol: null }), onStatus: () => () => {}, onEvent: () => () => {}, send: async () => ({}), close: () => {} }),
  }
  const frames = { ask: window.requestAnimationFrame, cancel: window.cancelAnimationFrame }
  window.requestAnimationFrame = (() => 1) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.requestAnimationFrame = frames.ask
    window.cancelAnimationFrame = frames.cancel
  })
  const hub = { state: createStore({ entries: [], focus: null }), installFailures: none, retain: () => () => {} }
  const props = {
    navigator, focused: true, deskActive: true, onClose: () => {}, onRenamed: () => {}, onTarget: () => {},
    storage: null, principal: "u1", rememberedPrincipal: "u1", views: { select: () => {} },
  }
  const renderTab = (tab: Record<string, unknown>) => root.render(
    <CarryProvider state={null} change={undefined} navigator={navigator as never}>
      <PasskeyContext.Provider value={hub as never}>
        <RoomWindow {...(props as unknown as Parameters<typeof RoomWindow>[0])} tab={tab as never} />
      </PasskeyContext.Provider>
    </CarryProvider>,
  )

  // 1. While creating, the footer shows the chosen project ("user").
  await act(async () => renderTab({
    id: "tab-new-room-1", kind: "room", title: "New Room", kernel: "k1", roomId: "creating-1",
    creating: { id: "c1", provider: "codex", model: "gpt-5", effort: "medium", mode: "build", permission: "required", project: "user" },
  }))
  const projectValue = () => host.querySelector<HTMLElement>("[data-room-project] .room-footer-value")
  assert.equal(projectValue()?.textContent, "user")
  assert.equal(projectValue()?.classList.contains("agent-inline-pending"), false)

  // 2. When resolveCreatingRoom transitions the same tab to the live roomId BEFORE list_rooms includes it,
  // the footer must keep "user" instead of flashing the wider "Project name" placeholder.
  await act(async () => renderTab({
    id: "tab-new-room-1", kind: "room", title: "user-1", kernel: "k1", roomId: "r-live-1",
  }))
  assert.equal(projectValue()?.textContent, "user", "live handoff must keep the chosen project until list_rooms arrives")
  assert.equal(projectValue()?.classList.contains("agent-inline-pending"), false, "live handoff must not flash agent-inline-pending")

  // 3. Once list_rooms arrives, live project data takes over cleanly.
  await act(async () => rooms.update(current => ({
    ...current,
    k1: { ...current.k1!, rooms: [{ id: "r-live-1", title: "user-1", projectId: "p-core", workflows: [] }] },
  })))
  assert.equal(projectValue()?.textContent, "core", "live listedRoom project replaces the handoff value once loaded")

  // 4. Switching the same component to a different unlisted tab clears the remembered handoff value.
  await act(async () => renderTab({
    id: "tab-other-room", kind: "room", title: "Other", kernel: "k1", roomId: "r-other-2",
  }))
  assert.equal(projectValue()?.classList.contains("agent-inline-pending"), true, "unlisted room on a different tab must not inherit an earlier room's project")
})

test("prototypeStyles and paneStripStyles keep .room-agent-secondary height steady in both expanded and collapsed panels", () => {
  const rules = [...prototypeStyles.matchAll(/\.terminal-os \.room-agent-secondary\s*\{[^}]*\}/g)].map(match => match[0])
  assert.ok(rules.length > 0, ".terminal-os .room-agent-secondary rule must exist in prototypeStyles")
  assert.ok(
    rules.some(rule => /min-height:\s*var\(--size-20\)/.test(rule)),
    ".room-agent-secondary must reserve var(--size-20) height matching .room-agent-provider",
  )
  assert.match(
    paneStripStyles,
    /\.terminal-os \.inner-panel-collapsed \.room-agent-secondary\s*>\s*:not\(\.room-agent-provider\)\s*\{\s*display:\s*none;\s*\}/,
    "collapsed Room panel must hide the empty placeholder span beside .room-agent-provider so 3px grid gap never shrinks when worktree arrives",
  )
})

test("unknown folder keeps the grey place without guessing and never shifts Room or Machine when the real project name arrives", async t => {
  const state = createStore(roomState("user-1", [agent("a1", "coder")]))
  const rooms = createStore<Record<string, { phase: { state: "ready" }; projects: readonly { id: string; name: string }[]; rooms: readonly { id: string; title: string; projectId?: string; workflows: readonly never[] }[] }>>({
    k1: { phase: { state: "ready" }, projects: [{ id: "p-chariox", name: "chariox" }], rooms: [] },
  })
  const session = {
    kernelId: "k1", roomId: "r-live-unknown", state, stops: createStore({ waits: [], wakes: [], prompts: [] }),
    refresh: async () => {}, refreshHistory: async () => {}, showing: () => {},
    followAgents: () => ({ update: () => {}, release: () => {} }), attachment: () => null, markRead: () => {}, close: () => {},
  }
  const navigator = {
    kernels: createStore({ byId: { k1: { id: "k1", name: "Studio", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected" }, serviceTierSupported: false } }, order: ["k1"] }),
    launch: createStore({ byKernel: { k1: { catalog: null, accountCatalogs: {}, agentConfigurations: {}, refreshing: false } } }),
    agents: createStore({ k1: { "r-live-unknown": state.get().agents } }),
    rooms,
    stops: { turns: none, ends: none, stop: async () => {} },
    prompts: {
      creationIssues: nothing, pending: none, failures: none, settingRefusals: none, queueChanges: none, pendingDeletes: none, pendingSpawns: none, configurationChanges: createStore(null),
      pendingSettings: createStore(new Map()), afterTurn: createStore(new Map()), configurationSnapshot: () => null, withPendingSettings: (_agent: unknown, value: unknown) => value,
      configuration: async () => ({ provider: "codex", model: "gpt-5" }), removedNow: () => false, hiddenNow: (_agent: unknown, reported: boolean) => reported,
    },
    warmLaunch: () => {}, rememberAgentConfiguration: () => {}, openRoom: () => session, openRoomSession: () => session,
    openViewLink: () => ({ status: () => ({ state: "closed", protocol: null }), onStatus: () => () => {}, onEvent: () => () => {}, send: async () => ({}), close: () => {} }),
  }
  const frames = { ask: window.requestAnimationFrame, cancel: window.cancelAnimationFrame }
  window.requestAnimationFrame = (() => 1) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.requestAnimationFrame = frames.ask
    window.cancelAnimationFrame = frames.cancel
  })
  const hub = { state: createStore({ entries: [], focus: null }), installFailures: none, retain: () => () => {} }
  const props = {
    navigator, focused: true, deskActive: true, onClose: () => {}, onRenamed: () => {}, onTarget: () => {},
    storage: null, principal: "u1", rememberedPrincipal: "u1", views: { select: () => {} },
  }
  const renderTab = (tab: Record<string, unknown>) => root.render(
    <CarryProvider state={null} change={undefined} navigator={navigator as never}>
      <PasskeyContext.Provider value={hub as never}>
        <RoomWindow {...(props as unknown as Parameters<typeof RoomWindow>[0])} tab={tab as never} />
      </PasskeyContext.Provider>
    </CarryProvider>,
  )

  // Unknown folder has creating.project = null: footer keeps Project first, shows the grey placeholder, and holds a fixed width for this opening.
  await act(async () => renderTab({
    id: "tab-unknown-1", kind: "room", title: "New Room", kernel: "k1", roomId: "creating-u1",
    creating: { id: "cu1", provider: "codex", model: "gpt-5", effort: "medium", mode: "build", permission: "required", project: null },
  }))
  const fieldOrder = () => [...host.querySelectorAll<HTMLElement>(".room-footer-context > .room-footer-field")].map(el => (
    el.hasAttribute("data-room-name") ? "name" : el.hasAttribute("data-room-kernel") ? "kernel" : el.hasAttribute("data-room-project") ? "project" : "other"
  ))
  const projectField = () => host.querySelector<HTMLElement>("[data-room-project]")
  const projectValue = () => host.querySelector<HTMLElement>("[data-room-project] .room-footer-value")
  assert.deepEqual(fieldOrder(), ["project", "name", "kernel"], "Room footer keeps Project, Room, machine order")
  assert.equal(projectField()?.dataset.heldSlot, "true", "unknown folder holds the Project slot width from the first picture")
  assert.equal(projectValue()?.classList.contains("agent-inline-pending"), true, "unknown folder shows the grey place while creating")
  assert.equal(projectValue()?.getAttribute("aria-hidden"), "true")
  assert.match(prototypeStyles, /\.terminal-os \.room-footer-field\[data-room-project\]\[data-held-slot="true"\]\s*\{\s*flex:\s*0 1 14ch;\s*width:\s*14ch;\s*\}/, "held Project slot reserves a fixed 14ch width so Room and Machine never shift when a shorter or longer project name arrives")

  // Once the kernel answers via list_rooms, the real project name fills the same held slot without shifting neighbours.
  await act(async () => renderTab({ id: "tab-unknown-1", kind: "room", title: "user-1", kernel: "k1", roomId: "r-live-unknown" }))
  assert.equal(projectValue()?.classList.contains("agent-inline-pending"), true, "still grey place until list_rooms carries the kernel project")
  assert.equal(projectField()?.dataset.heldSlot, "true")
  await act(async () => rooms.update(current => ({
    ...current,
    k1: { ...current.k1!, rooms: [{ id: "r-live-unknown", title: "user-1", projectId: "p-chariox", workflows: [] }] },
  })))
  assert.deepEqual(fieldOrder(), ["project", "name", "kernel"])
  assert.equal(projectValue()?.textContent, "chariox")
  assert.equal(projectValue()?.classList.contains("agent-inline-pending"), false)
  assert.equal(projectField()?.dataset.heldSlot, "true", "held slot stays fixed for this opening until the next opening")

  // A new opening whose project is already in list_rooms shows the name at once without holding the fixed placeholder slot.
  await act(async () => renderTab({ id: "tab-known-next", kind: "room", title: "user-1", kernel: "k1", roomId: "r-live-unknown" }))
  assert.equal(projectValue()?.textContent, "chariox")
  assert.equal(projectField()?.dataset.heldSlot, undefined, "already-known project uses natural width on the next opening")
})

test("creatingProjectName returns only already-known projects and never guesses a folder basename", () => {
  type Known = { name: string; kind?: string | null; workspace_id?: string | null; workspace_ids?: readonly string[] }
  const fn = (promptNewRoomActions as {
    creatingProjectName?: (
      projectName: string | null,
      options: { project: { kind: "default" | "new" | "existing" }; workspaceId: string; workspaceDirectory?: string },
      knownProjects: readonly Known[] | null,
    ) => string | null
  }).creatingProjectName
  assert.equal(typeof fn, "function", "prompt-new-room-actions exports creatingProjectName")

  // Unknown folder (empty loaded list, git remote checkout, worktree, etc.) returns null — never guesses a basename.
  assert.equal(
    fn!(null, { project: { kind: "default" }, workspaceId: "/home/user/" }, []),
    null,
    "unknown folder with empty project list returns null instead of guessing basename",
  )
  assert.equal(
    fn!(null, { project: { kind: "default" }, workspaceId: "/root/work/feature-worktree" }, []),
    null,
    "unknown git worktree folder returns null so remote repo name never clashes with a basename guess",
  )
  assert.equal(
    fn!("Release", { project: { kind: "new" }, workspaceId: "/home/user" }, []),
    "Release",
    "explicit chosen projectName is preserved unchanged",
  )

  // Known default project owning the folder returns its real kernel name (even if renamed).
  assert.equal(
    fn!(
      null,
      { project: { kind: "default" }, workspaceId: "/home/user/" },
      [{ name: "Studio", kind: "default", workspace_id: "/home/user" }],
    ),
    "Studio",
    "known default project owning workspace_id returns its known name",
  )
  assert.equal(
    fn!(
      null,
      { project: { kind: "default" }, workspaceId: "/home/other", workspaceDirectory: "/work/chariox/" },
      [{ name: "Chariox", kind: "default", workspace_id: "/work/main", workspace_ids: ["/work/chariox"] }],
    ),
    "Chariox",
    "known default project owning workspaceDirectory via workspace_ids returns its known name",
  )

  // Non-default project owning the folder, unloaded list, or root paths return null.
  assert.equal(
    fn!(null, { project: { kind: "default" }, workspaceId: "/work/repo" }, [{ name: "Core", kind: "named", workspace_id: "/work/repo" }]),
    null,
  )
  assert.equal(fn!(null, { project: { kind: "default" }, workspaceId: "/home/user" }, null), null)
  for (const badPath of ["/", "///", "\\", "", "   "]) {
    assert.equal(fn!(null, { project: { kind: "default" }, workspaceId: badPath }, []), null)
  }
})

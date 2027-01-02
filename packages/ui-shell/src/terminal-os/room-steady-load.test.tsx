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

test("Room footer keeps Project, Room, Machine order at natural width with no fixed slot clamp, showing grey bar only when unknown", async t => {
  const state = createStore(roomState("user-1", [agent("a1", "coder")]))
  const rooms = createStore<Record<string, { phase: { state: "ready" }; projects: readonly { id: string; name: string }[]; rooms: readonly { id: string; title: string; projectId?: string; workflows: readonly never[] }[] }>>({
    k1: { phase: { state: "ready" }, projects: [{ id: "p-long", name: "chariox-workspace-long" }], rooms: [] },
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

  // Unknown folder has creating.project = null: footer keeps Project, Room, Machine order, shows grey bar, and applies no fixed 14ch clamp.
  await act(async () => renderTab({
    id: "tab-unknown-1", kind: "room", title: "New Room", kernel: "k1", roomId: "creating-u1",
    creating: { id: "cu1", provider: "codex", model: "gpt-5", effort: "medium", mode: "build", permission: "required", project: null },
  }))
  const fieldOrder = () => [...host.querySelectorAll<HTMLElement>(".room-footer-context > .room-footer-field")].map(el => (
    el.hasAttribute("data-room-name") ? "name" : el.hasAttribute("data-room-kernel") ? "kernel" : el.hasAttribute("data-room-project") ? "project" : "other"
  ))
  const projectField = () => host.querySelector<HTMLElement>("[data-room-project]")
  const projectValue = () => host.querySelector<HTMLElement>("[data-room-project] .room-footer-value")
  assert.deepEqual(fieldOrder(), ["project", "name", "kernel"], "Room footer keeps Project, Room, Machine order")
  assert.equal(projectField()?.hasAttribute("data-held-slot"), false, "Project field must use natural width, never a fixed slot clamp")
  assert.doesNotMatch(prototypeStyles, /data-held-slot/, "prototypeStyles must not clamp [data-room-project] to a fixed width")
  assert.equal(projectValue()?.classList.contains("agent-inline-pending"), true, "unknown folder shows grey bar while creating")
  assert.equal(projectValue()?.getAttribute("aria-hidden"), "true")

  // Once the kernel answers via list_rooms, the real project name renders in full at natural width.
  await act(async () => renderTab({ id: "tab-unknown-1", kind: "room", title: "user-1", kernel: "k1", roomId: "r-live-unknown" }))
  assert.equal(projectValue()?.classList.contains("agent-inline-pending"), true, "still grey bar until list_rooms carries the kernel project")
  await act(async () => rooms.update(current => ({
    ...current,
    k1: { ...current.k1!, rooms: [{ id: "r-live-unknown", title: "user-1", projectId: "p-long", workflows: [] }] },
  })))
  assert.deepEqual(fieldOrder(), ["project", "name", "kernel"])
  assert.equal(projectValue()?.textContent, "chariox-workspace-long")
  assert.equal(projectValue()?.classList.contains("agent-inline-pending"), false)
  assert.equal(projectField()?.hasAttribute("data-held-slot"), false)
})

test("creatingProjectName matches kernel ensure_default_project rule (workspace_label, else last part of workspace_id) and returns null for unknown folders or collisions", () => {
  type Known = { name: string; kind?: string | null; workspace_id?: string | null; workspace_ids?: readonly string[] }
  type Target = { workspace_id?: string | null; workspace_label?: string | null; directory?: string | null }
  const fn = (promptNewRoomActions as {
    creatingProjectName?: (
      projectName: string | null,
      options: { project: { kind: "default" | "new" | "existing" }; workspaceId: string; workspaceDirectory?: string },
      knownProjects: readonly Known[] | null,
      launchTarget?: Target | null,
    ) => string | null
  }).creatingProjectName
  assert.equal(typeof fn, "function", "prompt-new-room-actions exports creatingProjectName")

  // Kernel rule: workspace_label if non-empty, else last part of workspace_id (canonicalized by kernel).
  // 1. Plain folder on launch target (no git remote -> workspace_label is null) -> last segment of workspace_id.
  assert.equal(
    fn!(
      null,
      { project: { kind: "default" }, workspaceId: "/tmp/studio" },
      [],
      { workspace_id: "/tmp/studio", workspace_label: null, directory: "/tmp/studio" },
    ),
    "studio",
    "plain folder on launch target uses last path segment matching kernel default_project_name",
  )
  assert.equal(
    fn!(
      null,
      { project: { kind: "default" }, workspaceId: "/tmp/chariox-workspace-long" },
      [],
      { workspace_id: "/tmp/chariox-workspace-long", workspace_label: null, directory: "/tmp/chariox-workspace-long" },
    ),
    "chariox-workspace-long",
    "long plain folder on launch target returns full name from first frame",
  )

  // 2. Git repository with an origin remote -> kernel workspace_label wins over folder basename.
  assert.equal(
    fn!(
      null,
      { project: { kind: "default" }, workspaceId: "/work/local-checkout" },
      [],
      { workspace_id: "/work/local-checkout", workspace_label: "acme/chariox", directory: "/work/local-checkout" },
    ),
    "acme/chariox",
    "repo with origin remote uses kernel workspace_label instead of local folder basename",
  )

  // 3. Second checkout / git worktree -> kernel canonicalizes workspace_id to common dir and supplies workspace_label (or null).
  assert.equal(
    fn!(
      null,
      { project: { kind: "default" }, workspaceId: "/work/main-repo" },
      [],
      { workspace_id: "/work/main-repo", workspace_label: null, directory: "/work/main-repo" },
    ),
    "main-repo",
    "second checkout without origin remote uses canonical common-dir basename from launch target",
  )
  assert.equal(
    fn!(
      null,
      { project: { kind: "default" }, workspaceId: "/work/main-repo" },
      [],
      { workspace_id: "/work/main-repo", workspace_label: "acme/chariox", directory: "/work/main-repo" },
    ),
    "acme/chariox",
    "second checkout with origin remote uses kernel workspace_label",
  )

  // 4. Name collision (exact or case-insensitive) with an active project -> returns null (grey bar, never flashes wrong unsuffixed name).
  assert.equal(
    fn!(
      null,
      { project: { kind: "default" }, workspaceId: "/tmp/studio" },
      [{ name: "studio", kind: "named", workspace_id: "/other/place" }],
      { workspace_id: "/tmp/studio", workspace_label: null, directory: "/tmp/studio" },
    ),
    null,
    "exact name collision returns null so kernel suffix (2) arrives without flashing wrong name",
  )
  assert.equal(
    fn!(
      null,
      { project: { kind: "default" }, workspaceId: "/tmp/studio" },
      [{ name: "STUDIO", kind: "default", workspace_id: "/other/studio" }],
      { workspace_id: "/tmp/studio", workspace_label: null, directory: "/tmp/studio" },
    ),
    null,
    "case-insensitive name collision returns null matching kernel project_name_key",
  )
  assert.equal(
    fn!(
      null,
      { project: { kind: "default" }, workspaceId: "/work/local-checkout" },
      [{ name: "Acme/Chariox", kind: "default", workspace_id: "/other/clone" }],
      { workspace_id: "/work/local-checkout", workspace_label: "acme/chariox", directory: "/work/local-checkout" },
    ),
    null,
    "workspace_label collision returns null",
  )

  // 5. Different folder picked in New Room (workspaceChanged) without an existing default project -> null (grey bar).
  assert.equal(
    fn!(
      null,
      { project: { kind: "default" }, workspaceId: "/tmp/studio", workspaceDirectory: "/tmp/other-folder" },
      [],
      { workspace_id: "/tmp/studio", workspace_label: null, directory: "/tmp/studio" },
    ),
    null,
    "different folder picked outside launch target returns null instead of guessing",
  )
  assert.equal(
    fn!(null, { project: { kind: "default" }, workspaceId: "/home/user/" }, [], null),
    null,
    "absent launch target returns null instead of guessing",
  )

  // 6. Explicit chosen projectName or existing default project owning the folder returns its real name.
  assert.equal(
    fn!("Release", { project: { kind: "new" }, workspaceId: "/home/user" }, [], null),
    "Release",
    "explicit chosen projectName is preserved unchanged",
  )
  assert.equal(
    fn!(
      null,
      { project: { kind: "default" }, workspaceId: "/home/user/" },
      [{ name: "Studio", kind: "default", workspace_id: "/home/user" }],
      null,
    ),
    "Studio",
    "known default project owning workspace_id returns its known name",
  )
  assert.equal(
    fn!(
      null,
      { project: { kind: "default" }, workspaceId: "/home/other", workspaceDirectory: "/work/chariox/" },
      [{ name: "Chariox", kind: "default", workspace_id: "/work/main", workspace_ids: ["/work/chariox"] }],
      null,
    ),
    "Chariox",
    "known default project owning workspaceDirectory via workspace_ids returns its known name",
  )

  // 7. Unloaded project list or unusable root paths return null.
  assert.equal(
    fn!(null, { project: { kind: "default" }, workspaceId: "/home/user" }, null, { workspace_id: "/home/user", workspace_label: null, directory: "/home/user" }),
    null,
  )
  for (const badPath of ["/", "///", "\\", "", "   "]) {
    assert.equal(fn!(null, { project: { kind: "default" }, workspaceId: badPath }, [], { workspace_id: badPath, workspace_label: null, directory: badPath }), null)
  }
})

test("creatingProjectName matches the kernel default-project naming rule across plain folder, origin repo, and second checkout", () => {
  type Known = { name: string; kind?: string | null; workspace_id?: string | null; workspace_ids?: readonly string[] }
  type Target = { workspace_id?: string | null; workspace_label?: string | null; directory?: string | null }
  const fn = (promptNewRoomActions as {
    creatingProjectName?: (
      projectName: string | null,
      options: { project: { kind: "default" | "new" | "existing" }; workspaceId: string; workspaceDirectory?: string },
      knownProjects: readonly Known[] | null,
      launchTarget?: Target | null,
    ) => string | null
  }).creatingProjectName
  assert.equal(typeof fn, "function")

  // Mirrors apps/kernel/base/src/session/service/core.rs (ensure_default_project):
  // workspace_label if non-empty, else last segment of canonical workspace_id.
  const kernelRule = (target: { workspace_id: string; workspace_label: string | null }): string => {
    const label = target.workspace_label?.trim()
    if (label) return label
    const last = target.workspace_id.replace(/[\\/]+$/, "").split(/[\\/]+/).filter(Boolean).at(-1)
    return last || "Project"
  }

  const cases: readonly { label: string; target: { workspace_id: string; workspace_label: string | null; directory: string } }[] = [
    { label: "plain folder (short)", target: { workspace_id: "/tmp/studio", workspace_label: null, directory: "/tmp/studio" } },
    { label: "plain folder (long)", target: { workspace_id: "/tmp/chariox-workspace-long", workspace_label: null, directory: "/tmp/chariox-workspace-long" } },
    { label: "repo with origin", target: { workspace_id: "/tmp/local-checkout", workspace_label: "example-org/example-repo", directory: "/tmp/local-checkout" } },
    { label: "second checkout without origin", target: { workspace_id: "/tmp/main-repo", workspace_label: null, directory: "/tmp/main-repo" } },
    { label: "second checkout with origin", target: { workspace_id: "/tmp/main-repo", workspace_label: "example-org/second-repo", directory: "/tmp/main-repo" } },
  ]
  for (const c of cases) {
    const expectedFromKernel = kernelRule(c.target)
    const fromPage = fn!(null, { project: { kind: "default" }, workspaceId: c.target.workspace_id }, [], c.target)
    assert.equal(fromPage, expectedFromKernel, `${c.label}: page name must equal kernel name (${expectedFromKernel})`)
    // Same workspace when an existing project already holds that name must return null (grey bar), never a wrong unsuffixed name.
    const colliding = fn!(null, { project: { kind: "default" }, workspaceId: c.target.workspace_id }, [{ name: expectedFromKernel.toUpperCase(), kind: "named", workspace_id: "/elsewhere" }], c.target)
    assert.equal(colliding, null, `${c.label}: name collision must keep grey bar instead of showing wrong name`)
  }
})

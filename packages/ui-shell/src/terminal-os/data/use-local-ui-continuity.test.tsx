// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { useMemo } from "react"
import { act, cleanup, render } from "@testing-library/react"
import {
  draftIdBelongsToKernel,
  LOCAL_UI_STATE_CONFLICT,
  type LocalUiStatePayload,
} from "@chariox/kernel-client/local-ui-state"
import {
  promptDraftId,
  readPromptDraft,
  savePromptDraft,
  type ClientStorage,
  type KernelEventRecord,
  type KernelId,
} from "@chariox/terminal-domain"
import {
  activeDesk,
  addDesk,
  deskName,
  initialShellState,
  loadShellState,
  saveShellState,
  switchShellMachine,
} from "@chariox/terminal-os-model"

import { useShellState } from "../use-shell-state.js"
import { announceStoredDraftsAdded, notifyPromptDraftChanged, subscribeHydratedPromptDrafts, subscribePromptDraftChanges } from "./prompt-draft-events.js"
import { useLocalUiContinuity } from "./use-local-ui-continuity.js"
import { memoryStorage } from "../shell-test-support.js"

test.afterEach(cleanup)

const nothingMissed = () => () => {}

class FakeKernelContinuityStore {
  revision = 0
  state: LocalUiStatePayload | null = null
  readonly kernelId: KernelId
  readonly saves: LocalUiStatePayload[] = []

  constructor(kernelId: string) {
    this.kernelId = kernelId as KernelId
  }

  requestKernel = async (targetKernelId: KernelId, request: Record<string, unknown>) => {
    assert.equal(targetKernelId, this.kernelId)
    if ("ReadLocalUiState" in request) {
      return {
        LocalUiStateSnapshot: {
          revision: this.revision,
          state: this.state ? structuredClone(this.state) : null,
        },
      }
    }
    if ("SaveLocalUiState" in request) {
      const body = request.SaveLocalUiState as { expected_revision: number; state: LocalUiStatePayload }
      if (body.expected_revision !== this.revision) {
        const error = Object.assign(new Error("conflict"), { code: LOCAL_UI_STATE_CONFLICT })
        throw error
      }
      for (const draft of body.state.drafts) {
        assert.equal(draftIdBelongsToKernel(draft.draft_id, this.kernelId), true)
      }
      this.revision += 1
      this.state = structuredClone(body.state)
      this.saves.push(structuredClone(body.state))
      return { LocalUiStateSaved: { revision: this.revision } }
    }
    throw new Error(`unexpected request: ${JSON.stringify(request)}`)
  }
}

function makeIdentity(principal: string, generation = 1) {
  return {
    principal: async () => principal,
    lastPrincipal: () => principal,
    generation: () => generation,
  }
}

async function flushAsync() {
  for (let i = 0; i < 6; i += 1) {
    await act(async () => {
      await new Promise(resolve => setTimeout(resolve, 5))
    })
  }
}

test("Row 1439: Cloud origin Desk 2 + unsent draft transfer cleanly to fresh Mode A local origin and preserve clears", async () => {
  const kernel = new FakeKernelContinuityStore("phone-a")
  const cloudStorage = memoryStorage()
  const localOriginStorage = memoryStorage()
  const targetDraftId = promptDraftId({
    kind: "agent",
    agent: { kernelId: "phone-a" as KernelId, sessionId: "room-1", agentId: "assistant-1" },
    source: "explicit",
  })
  const foreignDraftId = promptDraftId({
    kind: "agent",
    agent: { kernelId: "desktop-b" as KernelId, sessionId: "room-2", agentId: "assistant-2" },
    source: "explicit",
  })

  const latestSession: { current: ReturnType<typeof useShellState> | null } = { current: null }
  function Harness({ principal, storage }: { readonly principal: string; readonly storage: ClientStorage }) {
    const identity = useMemo(() => makeIdentity(principal), [principal])
    const navigator = useMemo(() => ({ onMissedEvents: nothingMissed, requestKernel: kernel.requestKernel }), [])
    const session = useShellState(identity, storage, true)
    latestSession.current = session
    useLocalUiContinuity({
      kernelId: kernel.kernelId,
      identity,
      navigator,
      storage,
      session,
      debounceMs: 0,
    })
    return null
  }

  // 1. Source origin (Cloud): user creates Desk 2 and writes an unsent draft for phone-a (plus a foreign draft that must not leak).
  const cloudView = render(<Harness principal="person-a" storage={cloudStorage} />)
  await flushAsync()
  assert.equal(latestSession.current?.status, "ready")
  await act(async () => {
    const s = latestSession.current
    if (s?.status === "ready") s.change(state => addDesk(state))
  })
  savePromptDraft(cloudStorage, "person-a", targetDraftId, { text: "unfinished synthetic note", attachments: [] })
  notifyPromptDraftChanged("person-a", targetDraftId, { text: "unfinished synthetic note", attachments: [] })
  savePromptDraft(cloudStorage, "person-a", foreignDraftId, { text: "other machine note", attachments: [] })
  notifyPromptDraftChanged("person-a", foreignDraftId, { text: "other machine note", attachments: [] })
  await flushAsync()

  assert.equal(kernel.state?.active_desk_id, "desk-2")
  assert.deepEqual(kernel.state?.drafts.map(d => ({ id: d.draft_id, text: d.text })), [
    { id: targetDraftId, text: "unfinished synthetic note" },
  ])
  cloudView.unmount()

  // 2. Destination origin (Mode A loopback, completely empty browser storage and distinct local principal):
  const hydratedEvents: string[][] = []
  const unsub = subscribeHydratedPromptDrafts((principal, ids) => {
    if (principal === "local-ui:phone-a") hydratedEvents.push([...ids])
  })
  try {
    const localView = render(<Harness principal="local-ui:phone-a" storage={localOriginStorage} />)
    await flushAsync()

    const localSession = latestSession.current
    assert.equal(localSession?.status, "ready")
    if (localSession?.status !== "ready") throw new Error("expected ready")
    assert.equal(deskName(localSession.state, activeDesk(localSession.state)), "Desk 2")
    assert.equal(readPromptDraft(localOriginStorage, "local-ui:phone-a", targetDraftId).text, "unfinished synthetic note")
    assert.equal(readPromptDraft(localOriginStorage, "local-ui:phone-a", foreignDraftId).text, "")
    assert.deepEqual(hydratedEvents, [[targetDraftId]])

    // 3. Clearing the draft on Mode A updates the kernel so a subsequent reload/port switch keeps it cleared.
    savePromptDraft(localOriginStorage, "local-ui:phone-a", targetDraftId, { text: "", attachments: [] })
    notifyPromptDraftChanged("local-ui:phone-a", targetDraftId, { text: "", attachments: [] })
    await flushAsync()
    assert.deepEqual(kernel.state?.drafts, [])
    localView.unmount()
  } finally {
    unsub()
  }

  // 4. Fresh loopback port after clear keeps Desk 2 and empty draft.
  const port2Storage = memoryStorage()
  const port2View = render(<Harness principal="local-ui:phone-a" storage={port2Storage} />)
  await flushAsync()
  const port2Session = latestSession.current
  assert.equal(port2Session?.status, "ready")
  if (port2Session?.status !== "ready") throw new Error("expected ready")
  assert.equal(deskName(port2Session.state, activeDesk(port2Session.state)), "Desk 2")
  assert.equal(readPromptDraft(port2Storage, "local-ui:phone-a", targetDraftId).text, "")
  port2View.unmount()
})

test("Row 1439: existing local draft and already-restored local Desks are never clobbered by remote kernel state", async () => {
  const kernel = new FakeKernelContinuityStore("phone-a")
  const targetDraftId = promptDraftId({
    kind: "agent",
    agent: { kernelId: "phone-a" as KernelId, sessionId: "room-1", agentId: "assistant-1" },
    source: "explicit",
  })
  kernel.revision = 3
  kernel.state = {
    desks: [{ id: "desk-1" }, { id: "desk-2" }],
    active_desk_id: "desk-2",
    drafts: [{ draft_id: targetDraftId, text: "older cloud draft", attachments: [] }],
  }

  const localOriginStorage = memoryStorage()
  // Local origin already has saved Desk 1 and its own non-empty local draft.
  saveShellState(localOriginStorage, "local-ui:phone-a", initialShellState())
  savePromptDraft(localOriginStorage, "local-ui:phone-a", targetDraftId, { text: "fresh local typing", attachments: [] })

  const latestSession: { current: ReturnType<typeof useShellState> | null } = { current: null }
  function Harness() {
    const identity = useMemo(() => makeIdentity("local-ui:phone-a"), [])
    const navigator = useMemo(() => ({ onMissedEvents: nothingMissed, requestKernel: kernel.requestKernel }), [])
    const session = useShellState(identity, localOriginStorage, true)
    latestSession.current = session
    useLocalUiContinuity({
      kernelId: kernel.kernelId,
      identity,
      navigator,
      storage: localOriginStorage,
      session,
      debounceMs: 0,
    })
    return null
  }

  const view = render(<Harness />)
  await flushAsync()
  const current = latestSession.current
  assert.equal(current?.status, "ready")
  if (current?.status !== "ready") throw new Error("expected ready")
  assert.equal(deskName(current.state, activeDesk(current.state)), "Desk 1")
  assert.equal(readPromptDraft(localOriginStorage, "local-ui:phone-a", targetDraftId).text, "fresh local typing")
  assert.equal(loadShellState(localOriginStorage, "local-ui:phone-a").state.activeDeskId, "desk-1")
  view.unmount()
})

test("Row 1439: CAS conflict re-reads latest kernel revision and persists newest local edit", async () => {
  const kernel = new FakeKernelContinuityStore("phone-a")
  const storage = memoryStorage()
  const targetDraftId = promptDraftId({
    kind: "agent",
    agent: { kernelId: "phone-a" as KernelId, sessionId: "room-1", agentId: "assistant-1" },
    source: "explicit",
  })

  let latestSession: ReturnType<typeof useShellState> | null = null
  function Harness() {
    const identity = useMemo(() => makeIdentity("person-a"), [])
    const navigator = useMemo(() => ({ onMissedEvents: nothingMissed, requestKernel: kernel.requestKernel }), [])
    const session = useShellState(identity, storage, true)
    latestSession = session
    useLocalUiContinuity({
      kernelId: kernel.kernelId,
      identity,
      navigator,
      storage,
      session,
      debounceMs: 0,
    })
    return null
  }

  const view = render(<Harness />)
  await flushAsync()
  // Simulate another tab advancing kernel revision behind our back (0 -> 4).
  kernel.revision = 4
  savePromptDraft(storage, "person-a", targetDraftId, { text: "newest local edit", attachments: [] })
  notifyPromptDraftChanged("person-a", targetDraftId, { text: "newest local edit", attachments: [] })
  await flushAsync()

  assert.equal(kernel.revision, 5)
  assert.equal(kernel.state?.drafts[0]?.text, "newest local edit")
  view.unmount()
})

/** Row 1900: a page that stays open while the kernel's set gains drafts, as it does when accounts are joined. */
async function openPage(kernel: FakeKernelContinuityStore, storage: ClientStorage) {
  function Harness() {
    const identity = useMemo(() => makeIdentity("person-a"), [])
    const navigator = useMemo(() => ({ onMissedEvents: nothingMissed, requestKernel: kernel.requestKernel }), [])
    const session = useShellState(identity, storage, true)
    useLocalUiContinuity({ kernelId: kernel.kernelId, identity, navigator, storage, session, debounceMs: 0 })
    return null
  }
  const view = render(<Harness />)
  await flushAsync()
  const of = (agentId: string) => promptDraftId({ kind: "agent", agent: { kernelId: kernel.kernelId, sessionId: "room-1", agentId }, source: "explicit" })
  const type = async (agentId: string, text: string) => {
    savePromptDraft(storage, "person-a", of(agentId), { text, attachments: [] })
    notifyPromptDraftChanged("person-a", of(agentId), { text, attachments: [] })
    await flushAsync()
  }
  const gain = (drafts: Record<string, string>) => {
    const known = kernel.state ?? { desks: [{ id: "desk-1" }], active_desk_id: "desk-1", drafts: [] }
    kernel.state = { ...known, drafts: [...known.drafts, ...Object.entries(drafts).map(([agentId, text]) => ({ draft_id: of(agentId), text, attachments: [] }))] }
    kernel.revision += 1
  }
  return {
    view, type, gain,
    shown: (agentId: string) => readPromptDraft(storage, "person-a", of(agentId)).text,
    stored: () => Object.fromEntries((kernel.state?.drafts ?? []).map(draft => [JSON.parse(draft.draft_id).at(-1), draft.text])),
  }
}

for (const [name, typedBefore] of [["a page that has saved drafts", true], ["a page that has saved nothing", false]] as const) {
  test(`Row 1900: ${name} keeps the drafts the kernel gained while it stayed open`, async () => {
    const kernel = new FakeKernelContinuityStore("phone-a")
    const page = await openPage(kernel, memoryStorage())
    if (typedBefore) await page.type("own", "my own text")
    page.gain({ earlier: "typed with the earlier account" })
    await page.type("another", "typed afterwards")
    const all = { ...(typedBefore ? { own: "my own text" } : {}), earlier: "typed with the earlier account", another: "typed afterwards" }
    assert.deepEqual(page.stored(), all)
    assert.equal(page.shown("earlier"), "typed with the earlier account")
    // Sent or emptied here, it goes from the kernel, too.
    await page.type("earlier", "")
    assert.ok(!("earlier" in page.stored()))
    page.view.unmount()
  })
}

test("Row 1900: a draft emptied here does not come back with the drafts the kernel gained", async () => {
  const kernel = new FakeKernelContinuityStore("phone-a")
  const page = await openPage(kernel, memoryStorage())
  await page.type("own", "my own text")
  page.gain({ earlier: "typed with the earlier account" })
  await page.type("own", "")
  assert.deepEqual(page.stored(), { earlier: "typed with the earlier account" })
  assert.equal(page.shown("own"), "")
  page.view.unmount()
})

test("Row 1900: after the join the drafts show without an edit, and a text typed here stays", async () => {
  const kernel = new FakeKernelContinuityStore("phone-a")
  const page = await openPage(kernel, memoryStorage())
  await page.type("own", "my own text")
  const hydrated: string[][] = []
  const stop = subscribeHydratedPromptDrafts((_principal, ids) => { hydrated.push(ids.map(id => JSON.parse(id).at(-1))) })
  page.gain({ earlier: "typed with the earlier account" })
  announceStoredDraftsAdded()
  await flushAsync()
  stop()
  assert.equal(page.shown("earlier"), "typed with the earlier account")
  assert.equal(page.shown("own"), "my own text")
  assert.deepEqual(hydrated, [["earlier"]], "the Prompt bar is told")
  assert.equal(kernel.saves.length, 1, "reading saves nothing")
  page.view.unmount()
})

test("Row 1439: non-desk shell mutations (such as switchShellMachine on boot) do not block Desk 2 hydration or overwrite kernel state", async () => {
  const kernel = new FakeKernelContinuityStore("phone-a")
  const initialDraftId = JSON.stringify(["assistant", "initial"])
  kernel.revision = 2
  kernel.state = {
    desks: [{ id: "desk-1" }, { id: "desk-2" }],
    active_desk_id: "desk-2",
    drafts: [{ draft_id: initialDraftId, text: "home screen assistant draft", attachments: [] }],
  }

  let releaseRead!: () => void
  const readGate = new Promise<void>(resolve => { releaseRead = resolve })
  const gatedRequestKernel = async (kid: KernelId, req: Record<string, unknown>) => {
    if ("ReadLocalUiState" in req) await readGate
    return kernel.requestKernel(kid, req)
  }

  const freshStorage = memoryStorage()
  const latestSession: { current: ReturnType<typeof useShellState> | null } = { current: null }
  function Harness() {
    const identity = useMemo(() => makeIdentity("local-ui:phone-a"), [])
    const navigator = useMemo(() => ({ onMissedEvents: nothingMissed, requestKernel: gatedRequestKernel }), [])
    const session = useShellState(identity, freshStorage, true)
    latestSession.current = session
    useLocalUiContinuity({
      kernelId: kernel.kernelId,
      identity,
      navigator,
      storage: freshStorage,
      session,
      debounceMs: 0,
    })
    return null
  }

  const view = render(<Harness />)
  await flushAsync()
  // Simulate index.tsx's boot useLayoutEffect calling switchShellMachine BEFORE ReadLocalUiState resolves.
  await act(async () => {
    const s = latestSession.current
    if (s?.status === "ready") s.change(state => switchShellMachine(state, "phone-a"))
  })
  releaseRead()
  await flushAsync()

  const restored = latestSession.current
  assert.equal(restored?.status, "ready")
  if (restored?.status !== "ready") throw new Error("expected ready")
  assert.equal(deskName(restored.state, activeDesk(restored.state)), "Desk 2")
  assert.equal(readPromptDraft(freshStorage, "local-ui:phone-a", initialDraftId).text, "home screen assistant draft")
  assert.equal(kernel.saves.length, 0, "boot hydration must not overwrite kernel state with Desk 1")
  view.unmount()
})

test("Row 1439: clearing a draft before hydrate never resurrects the stale kernel draft and preserves sibling drafts", async () => {
  const kernel = new FakeKernelContinuityStore("phone-a")
  const clearedDraftId = promptDraftId({
    kind: "agent",
    agent: { kernelId: "phone-a" as KernelId, sessionId: "room-1", agentId: "assistant-1" },
    source: "explicit",
  })
  const siblingDraftId = promptDraftId({
    kind: "agent",
    agent: { kernelId: "phone-a" as KernelId, sessionId: "room-2", agentId: "assistant-2" },
    source: "explicit",
  })
  kernel.revision = 2
  kernel.state = {
    desks: [{ id: "desk-1" }],
    active_desk_id: "desk-1",
    drafts: [
      { draft_id: clearedDraftId, text: "X", attachments: [] },
      { draft_id: siblingDraftId, text: "keep sibling", attachments: [] },
    ],
  }

  let releaseRead!: () => void
  const readGate = new Promise<void>(resolve => { releaseRead = resolve })
  const gatedRequestKernel = async (kid: KernelId, req: Record<string, unknown>) => {
    if ("ReadLocalUiState" in req) await readGate
    return kernel.requestKernel(kid, req)
  }

  const storage = memoryStorage()
  savePromptDraft(storage, "local-ui:phone-a", clearedDraftId, { text: "X", attachments: [] })

  const hydratedEvents: string[][] = []
  const unsub = subscribeHydratedPromptDrafts((principal, ids) => {
    if (principal === "local-ui:phone-a") hydratedEvents.push([...ids])
  })

  function Harness() {
    const identity = useMemo(() => makeIdentity("local-ui:phone-a"), [])
    const navigator = useMemo(() => ({ onMissedEvents: nothingMissed, requestKernel: gatedRequestKernel }), [])
    const session = useShellState(identity, storage, true)
    useLocalUiContinuity({
      kernelId: kernel.kernelId,
      identity,
      navigator,
      storage,
      session,
      debounceMs: 200,
    })
    return null
  }

  try {
    const view = render(<Harness />)
    await flushAsync()

    // User backspaces "X" to empty while ReadLocalUiState is still in flight.
    savePromptDraft(storage, "local-ui:phone-a", clearedDraftId, { text: "", attachments: [] })
    notifyPromptDraftChanged("local-ui:phone-a", clearedDraftId, { text: "", attachments: [] })

    releaseRead()
    await flushAsync()

    assert.equal(readPromptDraft(storage, "local-ui:phone-a", clearedDraftId).text, "", "cleared draft must stay empty after hydrate")
    assert.equal(readPromptDraft(storage, "local-ui:phone-a", siblingDraftId).text, "keep sibling", "untouched sibling draft still hydrates")
    assert.deepEqual(hydratedEvents, [[siblingDraftId]], "cleared draft must not be re-emitted as hydrated")
    assert.deepEqual(
      kernel.state?.drafts.map(d => ({ id: d.draft_id, text: d.text })),
      [{ id: siblingDraftId, text: "keep sibling" }],
      "kernel state drops cleared draft while keeping sibling draft",
    )
    view.unmount()
  } finally {
    unsub()
  }
})

test("Row 1439: emptying a draft flushes immediately without waiting for debounceMs and cancels pending non-empty writes", async () => {
  const kernel = new FakeKernelContinuityStore("phone-a")
  const draftId = promptDraftId({
    kind: "agent",
    agent: { kernelId: "phone-a" as KernelId, sessionId: "room-1", agentId: "assistant-1" },
    source: "explicit",
  })
  kernel.revision = 1
  kernel.state = {
    desks: [{ id: "desk-1" }],
    active_desk_id: "desk-1",
    drafts: [{ draft_id: draftId, text: "X", attachments: [] }],
  }

  const storage = memoryStorage()
  function Harness() {
    const identity = useMemo(() => makeIdentity("local-ui:phone-a"), [])
    const navigator = useMemo(() => ({ onMissedEvents: nothingMissed, requestKernel: kernel.requestKernel }), [])
    const session = useShellState(identity, storage, true)
    useLocalUiContinuity({
      kernelId: kernel.kernelId,
      identity,
      navigator,
      storage,
      session,
      debounceMs: 250,
    })
    return null
  }

  const view = render(<Harness />)
  await flushAsync()
  assert.equal(readPromptDraft(storage, "local-ui:phone-a", draftId).text, "X")

  // Clear "X" to empty: must flush immediately well before debounceMs (250 ms).
  savePromptDraft(storage, "local-ui:phone-a", draftId, { text: "", attachments: [] })
  notifyPromptDraftChanged("local-ui:phone-a", draftId, { text: "", attachments: [] })
  await flushAsync()
  assert.deepEqual(kernel.state?.drafts, [], "empty-draft clear flushes immediately instead of debouncing")

  // Type "Y" (debounced 250 ms) then immediately backspace to "": "Y" must never be saved to kernel.
  const savesAfterClear = kernel.saves.length
  savePromptDraft(storage, "local-ui:phone-a", draftId, { text: "Y", attachments: [] })
  notifyPromptDraftChanged("local-ui:phone-a", draftId, { text: "Y", attachments: [] })
  savePromptDraft(storage, "local-ui:phone-a", draftId, { text: "", attachments: [] })
  notifyPromptDraftChanged("local-ui:phone-a", draftId, { text: "", attachments: [] })
  await act(async () => {
    await new Promise(resolve => setTimeout(resolve, 300))
  })
  assert.equal(kernel.saves.length, savesAfterClear, "clearing cancels pending debounced non-empty draft timer")
  assert.deepEqual(kernel.state?.drafts, [])
  view.unmount()
})

test("Row 1439: clearing a draft while kernel is offline persists across reconnect without resurrection", async () => {
  const kernel = new FakeKernelContinuityStore("phone-a")
  const draftId = promptDraftId({
    kind: "agent",
    agent: { kernelId: "phone-a" as KernelId, sessionId: "room-1", agentId: "assistant-1" },
    source: "explicit",
  })
  kernel.revision = 1
  kernel.state = {
    desks: [{ id: "desk-1" }],
    active_desk_id: "desk-1",
    drafts: [{ draft_id: draftId, text: "X", attachments: [] }],
  }

  const snapshotFor = (next: "online" | "offline") => ({
    order: [kernel.kernelId],
    byId: {
      [kernel.kernelId]: { id: kernel.kernelId, presence: next, link: next === "online" ? { state: "ready" } : null },
    },
  })
  let snapshot = snapshotFor("online")
  const listeners = new Set<() => void>()
  const kernelsStore = {
    get: () => snapshot,
    subscribe: (listener: () => void) => {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
  }
  const setPresence = async (next: "online" | "offline") => {
    snapshot = snapshotFor(next)
    await act(async () => {
      for (const listener of listeners) listener()
    })
  }

  const storage = memoryStorage()
  function Harness() {
    const identity = useMemo(() => makeIdentity("local-ui:phone-a"), [])
    const navigator = useMemo(() => ({ onMissedEvents: nothingMissed, requestKernel: kernel.requestKernel, kernels: kernelsStore as never }), [])
    const session = useShellState(identity, storage, true)
    useLocalUiContinuity({
      kernelId: kernel.kernelId,
      identity,
      navigator,
      storage,
      session,
      debounceMs: 200,
    })
    return null
  }

  const view = render(<Harness />)
  await flushAsync()
  assert.equal(readPromptDraft(storage, "local-ui:phone-a", draftId).text, "X")

  // Kernel goes offline; user empties draft while offline.
  await setPresence("offline")
  await flushAsync()
  savePromptDraft(storage, "local-ui:phone-a", draftId, { text: "", attachments: [] })
  notifyPromptDraftChanged("local-ui:phone-a", draftId, { text: "", attachments: [] })
  await flushAsync()

  // Kernel reconnects: re-hydration must NOT resurrect "X" and must flush [] to kernel.
  await setPresence("online")
  await flushAsync()
  assert.equal(readPromptDraft(storage, "local-ui:phone-a", draftId).text, "", "offline clear survives reconnect")
  assert.deepEqual(kernel.state?.drafts, [], "reconnect flushes offline draft clear to kernel")
  view.unmount()
})

test("a draft edited before this part has loaded is told to it once, with what is stored then", () => {
  const heard: string[] = []
  notifyPromptDraftChanged("person-early", "early-draft", { text: "first", attachments: [] })
  const stop = subscribePromptDraftChanges((principal, id, draft) => heard.push(`${principal} ${id} ${draft.text}`), () => ({ text: "first and more", attachments: [] }))
  const stopSecond = subscribePromptDraftChanges(() => heard.push("again"), () => ({ text: "", attachments: [] }))
  stopSecond()
  stop()
  assert.deepEqual(heard, ["person-early early-draft first and more"])
})

test("Row 1881: saved Desks and drafts refused by a locked device are read again as soon as its link announces the unlock", async () => {
  const kernel = new FakeKernelContinuityStore("phone-a")
  const draftId = promptDraftId({
    kind: "agent",
    agent: { kernelId: "phone-a" as KernelId, sessionId: "room-1", agentId: "assistant-1" },
    source: "explicit",
  })
  kernel.revision = 3
  kernel.state = {
    desks: [{ id: "desk-1" }, { id: "desk-2" }],
    active_desk_id: "desk-2",
    drafts: [{ draft_id: draftId, text: "written before the restart", attachments: [] }],
  }
  let locked = true
  let reads = 0
  const lockedKernel = async (kernelId: KernelId, request: Record<string, unknown>) => {
    if ("ReadLocalUiState" in request) {
      reads += 1
      if (locked) throw Object.assign(new Error("This device is locked. Enter your PIN to unlock."), { code: "device_locked" })
    }
    return kernel.requestKernel(kernelId, request)
  }
  const handlers = new Set<(event: KernelEventRecord) => void>()
  const onMissedEvents = (_kernelId: KernelId, handler: (event: KernelEventRecord) => void) => { handlers.add(handler); return () => { handlers.delete(handler) } }
  const announce = async () => {
    await act(async () => { for (const handler of [...handlers]) handler({ event: "transport_resumed", session_id: "__kernel_resources__", resumed_from_event_id: null } as KernelEventRecord) })
    await flushAsync()
  }
  const storage = memoryStorage()
  const latest: { current: ReturnType<typeof useShellState> | null } = { current: null }
  function Harness() {
    const identity = useMemo(() => makeIdentity("local-ui:phone-a"), [])
    const navigator = useMemo(() => ({ onMissedEvents, requestKernel: lockedKernel }), [])
    const session = useShellState(identity, storage, true)
    latest.current = session
    useLocalUiContinuity({ kernelId: kernel.kernelId, identity, navigator, storage, session, debounceMs: 0 })
    return null
  }
  const view = render(<Harness />)
  await flushAsync()
  assert.equal(reads, 1, "a locked device is asked once")

  locked = false
  await announce()
  assert.equal(reads, 2, "the unlock asks again")
  const session = latest.current
  if (session?.status !== "ready") throw new Error("expected ready")
  assert.equal(deskName(session.state, activeDesk(session.state)), "Desk 2")
  assert.equal(readPromptDraft(storage, "local-ui:phone-a", draftId).text, "written before the restart")

  await announce()
  assert.equal(reads, 2, "what was answered is not asked for again")
  view.unmount()
  assert.equal(handlers.size, 0)
})

test("Row 3107: after a reload before the machine connects, sending removes the draft from a fresh phone page", async () => {
  const kernel = new FakeKernelContinuityStore("cedar")
  const storage = memoryStorage()
  const original = await openPage(kernel, storage)
  await original.type("assistant", "for cedar")
  assert.equal(original.stored().assistant, "for cedar")
  original.view.unmount()

  // The saved machine can appear in the top bar before the navigator has its link.
  const snapshot = (state: "connecting" | "ready") => ({
    order: [kernel.kernelId],
    byId: { [kernel.kernelId]: { id: kernel.kernelId, presence: "online", link: { state } } },
  })
  let current = snapshot("connecting")
  const listeners = new Set<() => void>()
  const kernels = {
    get: () => current,
    subscribe(listener: () => void) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
  }
  const requestKernel = async (id: KernelId, request: Record<string, unknown>) => {
    if (current.byId[id]?.link.state !== "ready") throw Error("The machine is not connected.")
    return kernel.requestKernel(id, request)
  }
  function Reload() {
    const identity = useMemo(() => makeIdentity("person-a"), [])
    const navigator = useMemo(() => ({ onMissedEvents: nothingMissed, requestKernel, kernels: kernels as never }), [])
    const session = useShellState(identity, storage, true)
    useLocalUiContinuity({ kernelId: kernel.kernelId, identity, navigator, storage, session })
    return null
  }
  const reloaded = render(<Reload />)
  await flushAsync()
  await act(async () => {
    current = snapshot("ready")
    for (const listener of listeners) listener()
  })
  await flushAsync()
  const id = kernel.state!.drafts[0]!.draft_id
  const cleared = { text: "", attachments: [] }
  savePromptDraft(storage, "person-a", id, cleared)
  notifyPromptDraftChanged("person-a", id, cleared, true)
  await flushAsync()
  reloaded.unmount()

  const fresh = await openPage(kernel, memoryStorage())
  assert.equal(fresh.shown("assistant"), "")
  assert.deepEqual(kernel.state?.drafts, [])
  fresh.view.unmount()
})

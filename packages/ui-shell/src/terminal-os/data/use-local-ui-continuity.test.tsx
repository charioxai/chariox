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
import {
  notifyPromptDraftChanged,
  subscribeHydratedPromptDrafts,
  useLocalUiContinuity,
} from "./use-local-ui-continuity.js"
import { memoryStorage } from "../shell-test-support.js"

test.afterEach(cleanup)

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
    const navigator = useMemo(() => ({ requestKernel: kernel.requestKernel }), [])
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
    const navigator = useMemo(() => ({ requestKernel: kernel.requestKernel }), [])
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
    const navigator = useMemo(() => ({ requestKernel: kernel.requestKernel }), [])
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
    const navigator = useMemo(() => ({ requestKernel: gatedRequestKernel }), [])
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

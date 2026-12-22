import assert from "node:assert/strict"
import test from "node:test"
import { selectResponsePaneAgents } from "./response-pane-selection.js"
import { cycleRoomListLaunchKernel, cycleRoomListLaunchMachine } from "./room-list-runtime-placement.js"
import { roomWorkflowInventoryPayload } from "./room-workflows.js"
import { normalizeRuntimeSessionWithAgentActivity } from "./runtime-session-normalization.js"
import {
  sessionHistoryFragmentsAreAdjacent,
  transcriptHistoryFragmentsAreAdjacent,
  transcriptHistoryFragmentShouldDefer,
} from "./session-history-fragments.js"
import type { RuntimeSession } from "./kernel-types.js"

test("selectResponsePaneAgents and room-list placement cycle guard NaN/Infinity inputs", () => {
  const selection = selectResponsePaneAgents([{ id: "a1" }, { id: "a2" }], "a1", true, Number.NaN)
  assert.equal(selection.visibleAgents.length, 2)
  assert.equal(selection.screenIndex, 0)
  assert.equal(selection.screenCount, 1)

  const remote = {
    machines: [{ machine_id: "m1", display_name: "M1" }],
    kernels: [{ kernel_id: "k1", machine_id: "m1" }, { kernel_id: "k2", machine_id: "m1" }],
  }
  const cycledMachine = cycleRoomListLaunchMachine({ selectedMachineRef: "local" }, remote, Number.NaN)
  assert.equal(cycledMachine.selectedMachineRef, "local")
  const cycledKernel = cycleRoomListLaunchKernel({ selectedMachineRef: "m1", selectedKernelRef: "k1" }, remote, Number.POSITIVE_INFINITY)
  assert.equal(cycledKernel.selectedKernelRef, "k1")
})

test("roomWorkflowInventoryPayload rejects arrays, prototype-inherited fields, and unsafe counts", () => {
  const inherited = Object.create({
    session_id: "s1",
    home_kernel_id: "k1",
    revision: "1",
    workflow_count: 0,
    workflows: [],
  })
  assert.equal(roomWorkflowInventoryPayload(inherited, "s1"), null)
  assert.equal(roomWorkflowInventoryPayload(Object.assign([], {
    session_id: "s1",
    home_kernel_id: "k1",
    revision: "1",
    workflow_count: 0,
    workflows: [],
  }), "s1"), null)
  assert.equal(roomWorkflowInventoryPayload({
    session_id: "s1",
    home_kernel_id: "k1",
    revision: "1",
    workflow_count: Number.MAX_SAFE_INTEGER + 10,
    workflows: [],
  }, "s1"), null)
})

test("runtime-session-normalization and session-history-fragments reject non-plain records and non-finite/negative indices", () => {
  const baseSession = {
    id: "s1",
    agents: [{ id: "a1" }],
    prompt_states: [] as unknown,
    agent_activity: [] as unknown,
  } as unknown as RuntimeSession
  const normalized = normalizeRuntimeSessionWithAgentActivity({
    session: baseSession,
    agent_activity: { a1: { status: "idle" } } as unknown as RuntimeSession["agent_activity"],
    agent_activity_revision: Number.NaN,
  })
  assert.equal(normalized.prompt_states, undefined)
  assert.equal("agent_activity_revision" in normalized, false)

  assert.equal(sessionHistoryFragmentsAreAdjacent(
    { entry_index: Number.POSITIVE_INFINITY, fragment_end: Number.POSITIVE_INFINITY },
    { entry_index: Number.POSITIVE_INFINITY, fragment_start: Number.POSITIVE_INFINITY },
  ), false)
  assert.equal(transcriptHistoryFragmentsAreAdjacent(
    { historyEntryIndex: -1, historyFragmentEnd: 10 },
    { historyEntryIndex: -1, historyFragmentStart: 10 },
  ), false)
  assert.equal(transcriptHistoryFragmentShouldDefer({ historyFragmentStart: Number.POSITIVE_INFINITY }), false)
  assert.equal(transcriptHistoryFragmentShouldDefer({ historyFragmentStart: 1.5 }), false)
  assert.equal(transcriptHistoryFragmentShouldDefer({ historyFragmentStart: 4 }), true)
})

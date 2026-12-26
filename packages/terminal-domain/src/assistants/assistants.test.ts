// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId } from "../platform/kernel-link.js"
import {
  assistantKey,
  assistantRowFromView,
  assistantStatusDot,
  createMemoryAssistantsController,
  defaultAssistantOf,
  type PersonAssistantRow,
} from "./assistants.js"
import { filterAssistants, offeredAssistantMachines } from "./assistant-filters.js"

const row = (overrides: Partial<PersonAssistantRow>): PersonAssistantRow => ({
  id: "a1",
  kernel_id: "k-mac" as KernelId,
  machine: "Mac Studio",
  unreachable: false,
  name: "Personal",
  is_default: false,
  status: "idle",
  provider: "codex",
  model: "gpt-0.2-example",
  account_profile: "work",
  last_active_ms: 1000,
  ...overrides,
})

test("row 1135: filterAssistants filters by machine and search query and orders default first", () => {
  const rows = [
    row({ id: "a1", kernel_id: "k-mac" as KernelId, machine: "Mac Studio", name: "Ops", is_default: false, last_active_ms: 5000 }),
    row({ id: "a2", kernel_id: "k-b3" as KernelId, machine: "b3", name: "Chief", is_default: true, last_active_ms: 1000 }),
    row({ id: "a3", kernel_id: "k-mac" as KernelId, machine: "Mac Studio", name: "Research", is_default: false, last_active_ms: 2000 }),
  ]

  assert.deepEqual(
    filterAssistants(rows, { machineId: null, query: "" }).map(entry => entry.id),
    ["a2", "a1", "a3"],
  )
  assert.deepEqual(
    filterAssistants(rows, { machineId: "k-mac", query: "" }).map(entry => entry.id),
    ["a1", "a3"],
  )
  assert.deepEqual(
    filterAssistants(rows, { machineId: null, query: "b3" }).map(entry => entry.id),
    ["a2"],
  )
  assert.deepEqual(
    filterAssistants(rows, { machineId: "k-mac", query: "res" }).map(entry => entry.id),
    ["a3"],
  )
})

test("row 1135: offeredAssistantMachines deduplicates and sorts machines across rows and directory", () => {
  const choices = offeredAssistantMachines(
    [row({ kernel_id: "k-b3" as KernelId, machine: "b3" })],
    [
      { id: "k-mac" as KernelId, name: "Mac Studio" },
      { id: "k-b3" as KernelId, name: "b3" },
    ],
  )
  assert.deepEqual(choices, [
    { value: "k-b3", label: "b3" },
    { value: "k-mac", label: "Mac Studio" },
  ])
})

test("row 1135: memory assistants controller marks first assistant default and reassigns default on switch/remove", () => {
  const controller = createMemoryAssistantsController()
  assert.equal(defaultAssistantOf(controller.rows.get()), null)

  const ensured = controller.ensureDefault({ kernelId: "k-mac" as KernelId, machineName: "Mac Studio" })
  assert.equal(ensured.created, true)
  const first = ensured.assistant
  assert.equal(first.is_default, true)
  assert.equal(first.name, "Assistant")

  const ensuredAgain = controller.ensureDefault({ kernelId: "k-b3" as KernelId, machineName: "b3" })
  assert.equal(ensuredAgain.created, false)
  assert.equal(ensuredAgain.assistant.id, first.id)

  const second = controller.create({ kernelId: "k-b3" as KernelId, machineName: "b3", name: "Ops" })
  assert.equal(second.is_default, false)

  controller.setDefault(assistantKey(second))
  assert.equal(defaultAssistantOf(controller.rows.get())?.id, second.id)

  controller.remove(assistantKey(second))
  assert.equal(defaultAssistantOf(controller.rows.get())?.id, first.id)
})

test("row 1135: assistantRowFromView maps Row 1134 AssistantView wire shape", () => {
  const mapped = assistantRowFromView("k-b3" as KernelId, {
    assistant_id: "assistant-abc123",
    name: "Chief",
    provider: "codex",
    model: "gpt-0.2-example",
    account_profile: "work",
    effort: "high",
    is_default: true,
    default_since_ms: 4200,
    thread: { session_id: "sess-hidden-1", agent_id: "agent-1" },
    created_at_ms: 4000,
    machine_alias: "b3",
    activity: "waiting",
  })
  assert.equal(assistantKey(mapped), "k-b3/assistant-abc123")
  assert.equal(mapped.machine, "b3")
  assert.equal(mapped.status, "waiting")
  assert.equal(mapped.session_id, "sess-hidden-1")
  assert.equal(mapped.agent_id, "agent-1")
  assert.equal(mapped.default_since_ms, 4200)

  // Authoritative machine display name wins over raw kernel hostname/alias so menu, list, footer, and composer always match.
  const withDisplayName = assistantRowFromView(
    "k-b3" as KernelId,
    {
      assistant_id: "assistant-abc123",
      name: "Chief",
      provider: "opencode",
      model: "opencode/big-pickle",
      account_profile: "opencode-test-profile",
      is_default: true,
      thread: { session_id: "sess-hidden-1", agent_id: "agent-1" },
      created_at_ms: 4000,
      machine_alias: "ns3042610",
    },
    { machineName: "ns3042610-2" },
  )
  assert.equal(withDisplayName.machine, "ns3042610-2")
})

test("row 1135: assistantStatusDot matches Room agent dot mapping", () => {
  assert.equal(assistantStatusDot({ unreachable: true, status: "working" }), "unreachable")
  assert.equal(assistantStatusDot({ unreachable: false, status: "working" }), "working")
  assert.equal(assistantStatusDot({ unreachable: false, status: "waiting" }), "waiting")
  assert.equal(assistantStatusDot({ unreachable: false, status: "blocked" }), "error")
  assert.equal(assistantStatusDot({ unreachable: false, status: "done" }), "unread")
  assert.equal(assistantStatusDot({ unreachable: false, status: "idle" }), "idle")
})

test("row 1135: defaultAssistantOf picks the newest default_since_ms across machines", () => {
  const older = row({ id: "a1", kernel_id: "k-mac" as KernelId, machine: "Mac Studio", is_default: true, default_since_ms: 1000 })
  const newer = row({ id: "a2", kernel_id: "k-b3" as KernelId, machine: "b3", is_default: true, default_since_ms: 5000 })
  assert.equal(defaultAssistantOf([older, newer])?.id, "a2")
})

test("an assistant without the default mark is never taken for the person's default: the machine is asked for one", () => {
  assert.equal(defaultAssistantOf([row({ id: "a1", is_default: false, default_since_ms: null })]), null)
})

test("row 2392: creating the first assistant never makes it default by itself", () => {
  const controller = createMemoryAssistantsController()
  const created = controller.create({ kernelId: "k-b3" as KernelId, machineName: "b3", name: "Helper" })
  assert.equal(created.is_default, false)
  assert.equal(created.default_since_ms, null)
  assert.equal(defaultAssistantOf(controller.rows.get()), null)

  const second = controller.create({ kernelId: "k-b3" as KernelId, machineName: "b3", name: "Ops" })
  assert.equal(second.is_default, false)
  assert.equal(second.default_since_ms, null)

  // Removing a non-default assistant never spontaneously makes another assistant default.
  controller.remove(assistantKey(second))
  assert.equal(defaultAssistantOf(controller.rows.get()), null)
  assert.equal(controller.rows.get()[0]?.is_default, false)
})

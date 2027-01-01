// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import { feedDeliveryLink, subscribeToUpdates, type FeedRecipient } from "./feed-subscriptions.js"
import type { KernelId, KernelRequest } from "./platform/kernel-link.js"

const garden = "garden" as KernelId
const receiver = "receiver" as KernelId
const source = { kind: "feed", workflow_id: "project", exit_node_id: "software_updates", kernel_id: garden, available: true, source_id: "right" }
const publications = { WorkflowPublicationsListed: { publications: [
  { id: "inactive", enabled: false, kind: "event_based", workflow_id: "triage" },
  { id: "notify", enabled: true, kind: "event_based", workflow_id: "triage" },
] } }
function machine(sources = [{ ...source, source_id: "wrong", kernel_id: receiver }, source]) {
  const writes: KernelRequest[] = []
  async function send(id: KernelId, request: KernelRequest): Promise<Record<string, unknown>> {
    assert.equal(id, receiver)
    if ("ListWorkflowNotifications" in request) return { WorkflowNotifications: { sources } }
    if ("ListWorkflowPublications" in request) return publications
    writes.push(request)
    return "AttachWorkflowNotification" in request ? { WorkflowNotificationAttached: {} } : { AgentTriggerCreated: {} }
  }
  return { send, writes }
}
const target = { kernel: receiver, room: "room", id: "triage", name: "June" }
for (const kind of ["agent", "assistant", "workflow"] as const) {
  test(kind + " uses the chosen project machine and filters from the first delivery", async () => {
    const recipient: FeedRecipient = { ...target, kind }
    for (const security of [false, true]) {
      const { send, writes } = machine()
      await subscribeToUpdates(send, garden, "project", recipient, security, 1168)
      const options = security ? [{ name: "security", value: true }] : []
      assert.deepEqual(writes, [kind === "workflow"
        ? { AttachWorkflowNotification: { session_id: "room", source_id: "right", publication_ref: "notify", options } }
        : { CreateAgentTrigger: { session_id: "room", agent_id: "triage", source: { kind: "notification", source: { workflow: { source_id: "right" } }, options } } }])
    }
  })
}

test("a missing project or older workflow receiver never becomes an unfiltered subscription", async () => {
  const recipient = { ...target, kind: "workflow" as const }
  for (const protocol of [null, 1166, 1167]) {
    const { send, writes } = machine()
    await assert.rejects(subscribeToUpdates(send, garden, "project", recipient, true, protocol), /Update .*filter/)
    assert.equal(writes.length, 0)
  }
  const { send, writes } = machine([{ ...source, available: false }])
  await assert.rejects(subscribeToUpdates(send, garden, "project", recipient, true, 1168), /project/)
  assert.equal(writes.length, 0)
})

test("a feed needs both machines and uses the recipient’s current protocol for choices", () => {
  const local = { connectivity: { state: "connected", protocol: 1168 } } as const
  const remote = { connectivity: { state: "connected", protocol: 1167 } } as const
  const pending = { connectivity: { state: "connecting" } } as const
  assert.equal(feedDeliveryLink(local, undefined), null)
  assert.equal(feedDeliveryLink(local, pending), null)
  assert.equal(feedDeliveryLink(pending, remote), null)
  assert.equal(feedDeliveryLink(local, remote)?.protocol, 1167)
  assert.equal(feedDeliveryLink(remote, local)?.protocol, 1168)
})

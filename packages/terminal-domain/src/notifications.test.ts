// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { WorkflowNotificationSourceSummary, AppInstallationSummary, AppAutomationSummary } from "@chariox/kernel-client/notifications"
// MP-08 / MP-09 / MP-10 / MP-11: fixtures match the repinned kernel's serialized replies.
import assert from "node:assert/strict"
import test from "node:test"
import { notificationInventory, endpointNotificationBindings, createNotificationAgentTrigger } from "./notifications.js"

const workflow = { kind: "workflow_exit", source_id: "release", kernel_id: "kernel", session_id: "room", workflow_id: "workflow", exit_node_id: "exit", exit_ordinal: 1, name: "Release pipeline", display_name: "Release pipeline", available: true } satisfies WorkflowNotificationSourceSummary
const installation = { installation_id: "installed", app_id: "issues", events: [{ name: "changed", label: "Issue changed" }], active_release: { version: "1", publisher_id: "publisher", package_digest: "digest", schema_version: 1 }, admission_paused: false, channel: "release", dev_room_id: null, generation: "1", pending_generation: null, data_kept: false } satisfies AppInstallationSummary
const automation = { target_kind: "workflow_endpoint", automation_id: "binding", revision: 1, event_name: "changed", event_version: 1, session_id: "room", publication_id: "publication", endpoint_id: "entry", queue_id: "queue", scheduled: false, status: "active" } satisfies AppAutomationSummary

test("notification inventory uses the serialized workflow name and current App fields", async () => {
  const requests: Record<string, unknown>[] = []
  const inventory = await notificationInventory(async request => {
    requests.push(request)
    if (request.ListWorkflowNotifications) return { WorkflowNotifications: { sources: [workflow], subscriptions: [], diagnostics: [] } }
    if (request.ListAppInstallations) return { AppInstallationsListed: { installations: [installation], next_cursor: null } }
    if (request.ListAppAutomations) return { AppAutomations: { installation_id: "installed", automations: [automation] } }
    throw Error("unexpected request")
  }, "room", true)
  assert.equal(inventory.sources[0]?.name, "Release pipeline")
  assert.equal(inventory.sources[1]?.name, "issues · Issue changed")
  assert.deepEqual(requests[1], { ListAppInstallations: { session_id: "room", after: null, limit: 100 } })
  assert.deepEqual(requests[2], { ListAppAutomations: { installation_id: "installed", session_id: "room" } })
  assert.deepEqual(endpointNotificationBindings(inventory, "room", "workflow", "entry", [{ id: "publication", workflow_id: "workflow" }])[0]?.remove, { DisableAppAutomation: { session_id: "room", installation_id: "installed", automation_id: "binding", expected_revision: 1 } })
})

test("notification agent requests use the shared queue-only trigger contract", () => {
  assert.deepEqual(createNotificationAgentTrigger("room", "agent", { workflow: { source_id: "release" } }), { CreateAgentTrigger: { session_id: "room", agent_id: "agent", source: { kind: "notification", source: { workflow: { source_id: "release" } } } } })
})


test("two notifying exits retain the kernel's disambiguated display names", async () => {
  const inventory = await notificationInventory(async request => {
    if (request.ListWorkflowNotifications) return { WorkflowNotifications: { sources: [1, 2].map(n => ({ ...workflow, source_id: `release-${n}`, exit_node_id: `exit-${n}`, exit_ordinal: n, name: "release", display_name: `release-${n}` })), subscriptions: [], diagnostics: [] } }
    return { AppInstallationsListed: { installations: [], next_cursor: null } }
  }, "room")
  assert.deepEqual(inventory.sources.map(row => row.name), ["release-1", "release-2"])
})

// MP-08 / MP-09 / MP-10 / MP-11: removed App events remain removable bindings.
test("an App update removing a subscribed event retains its broken binding", async () => {
  let updated = false
  const send = async (request: Record<string, unknown>) => {
    if (request.ListWorkflowNotifications) return { WorkflowNotifications: { sources: [], subscriptions: [] } }
    if (request.ListAppInstallations) return { AppInstallationsListed: { installations: [{ ...installation, events: updated ? [{ name: "replacement", label: "Replacement" }] : installation.events }], next_cursor: null } }
    if (request.ListAppAutomations) return { AppAutomations: { automations: [{ ...automation, status: updated ? "broken" : "active" }] } }
    throw Error("unexpected request")
  }
  const bindings = async () => endpointNotificationBindings(await notificationInventory(send, "room", true), "room", "workflow", "entry", [{ id: "publication", workflow_id: "workflow" }])
  const before = await bindings()
  assert.equal(before[0]?.source.available, true)
  updated = true
  const after = await bindings()
  assert.equal(after.length, 1, "the broken subscription must retain its Remove action")
  assert.equal(after[0].source.available, false)
  assert.equal(after[0].source.name, "issues · changed")
  assert.deepEqual(after[0].source.source, { app: { installation_id: "installed", event_name: "changed" } })
  assert.deepEqual(after[0].remove, before[0].remove)
})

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
  assert.equal(inventory.sources[0]?.name, "issues · Issue changed")
  assert.equal(inventory.sources[1]?.name, "Release pipeline")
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

test("row 3395: notificationInventory classifies Apps, Workflows, Machines, deduplicates App events, and sorts online before offline", async () => {
  const deviceOnline = { kind: "device", source_id: "dev-home", kernel_id: "kernel-home", session_id: "kernel-home", workflow_id: "device", exit_node_id: "event", exit_ordinal: 0, name: "Device events", display_name: "Device events", available: true } satisfies WorkflowNotificationSourceSummary
  const cardsOffline = { kind: "person_cards", source_id: "cards-cedar", kernel_id: "kernel-cedar", session_id: "kernel-cedar", workflow_id: "person_cards", exit_node_id: "event", exit_ordinal: 0, name: "person_cards", display_name: "Cards that need you", available: false } satisfies WorkflowNotificationSourceSummary
  const presenceOnline = { kind: "kernel_presence", source_id: "pres-home", kernel_id: "kernel-home", session_id: "kernel_presence", workflow_id: "kernel_presence", exit_node_id: "event", exit_ordinal: 0, name: "kernel_presence", display_name: "Kernel presence", available: true } satisfies WorkflowNotificationSourceSummary
  const appEventDup = { kind: "app_event", source_id: "app_event_dup", kernel_id: "kernel-home", session_id: "installed", workflow_id: "route-1", exit_node_id: "changed", exit_ordinal: 0, name: "changed", display_name: "Changed", available: true } satisfies WorkflowNotificationSourceSummary
  const remoteAppEvent = { kind: "app_event", source_id: "app_mail_remote", kernel_id: "kernel-laptop", session_id: "inst-mail", workflow_id: "route-mail", exit_node_id: "new_message", exit_ordinal: 0, name: "new_message", display_name: "Mail · New message", available: true, machine_name: "Garden laptop", icon: "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'><rect width='20' height='14' x='2' y='5'/></svg>" } satisfies WorkflowNotificationSourceSummary

  const inventory = await notificationInventory(async request => {
    if (request.ListWorkflowNotifications) {
      return {
        WorkflowNotifications: {
          sources: [cardsOffline, appEventDup, remoteAppEvent, deviceOnline, workflow, presenceOnline],
          subscriptions: [],
          diagnostics: [],
        },
      }
    }
    if (request.ListAppInstallations) return { AppInstallationsListed: { installations: [installation], next_cursor: null } }
    throw Error("unexpected request")
  }, "room")

  // Groups must be Apps -> Workflows -> Machines (no machine sources inside Workflows, no duplicate App event).
  const groups = inventory.sources.map(s => s.group)
  const appIdx = groups.indexOf("Apps")
  const wfIdx = groups.indexOf("Workflows")
  const machineIdx = groups.indexOf("Machines" as never)
  assert.ok(appIdx >= 0 && wfIdx > appIdx && machineIdx > wfIdx, `expected Apps < Workflows < Machines, got ${JSON.stringify(groups)}`)
  const appRows = inventory.sources.filter(s => s.group === "Apps")
  assert.equal(appRows.length, 2, "local AppEvent deduplicated while remote AppEvent kept under Apps")
  const mailRow = appRows.find(s => s.id === "app_mail_remote")
  assert.equal(mailRow?.appName, "Mail")
  assert.equal(mailRow?.eventLabel, "New message")
  assert.equal(mailRow?.kernelName, "Garden laptop")
  assert.ok(mailRow?.icon?.startsWith("data:image/svg+xml,"), "remote AppEvent retains its signed icon")
  const machineRows = inventory.sources.filter(s => s.group === ("Machines" as never))
  assert.equal(machineRows.length, 3, "Device, PersonCards, and KernelPresence belong under Machines")
  assert.equal(machineRows[0]?.available, true, "online machine sources come before offline ones")
  assert.equal(machineRows.at(-1)?.available, false, "offline machine sources come at the end")
})

test("ended and deleted Room workflow subscriptions keep plain names and stay out of the picker", async () => {
  const endedSource = {
    kind: "workflow_exit",
    source_id: "wf_source_ended_999",
    kernel_id: "kernel-home",
    session_id: "room-ended",
    workflow_id: "wf-ended",
    exit_node_id: "exit-1",
    exit_ordinal: 1,
    name: "stale-workflow",
    display_name: "stale-workflow",
    available: false,
    machine_name: "Orchard",
    room_title: "Old Room",
  } satisfies WorkflowNotificationSourceSummary
  const offlinePeerWorkflow = {
    kind: "workflow_exit",
    source_id: "wf_source_cedar_111",
    kernel_id: "kernel-cedar",
    session_id: "room-cedar",
    workflow_id: "wf-cedar",
    exit_node_id: "exit-1",
    exit_ordinal: 1,
    name: "cedar-nightly",
    display_name: "cedar-nightly",
    available: false,
    machine_name: "Cedar",
    room_title: "Nightly",
  } satisfies WorkflowNotificationSourceSummary
  const offlinePeerUnsubWorkflow = {
    kind: "workflow_exit",
    source_id: "wf_source_cedar_222",
    kernel_id: "kernel-cedar",
    session_id: "room-cedar",
    workflow_id: "wf-cedar-2",
    exit_node_id: "exit-1",
    exit_ordinal: 1,
    name: "cedar-backup",
    display_name: "cedar-backup",
    available: false,
    machine_name: "Cedar",
    room_title: "Backups",
  } satisfies WorkflowNotificationSourceSummary
  const subEnded = {
    subscription_id: "sub-ended",
    source_id: "wf_source_ended_999",
    owner_user_id: "local",
    created_by_user_id: "local",
    target_kernel_id: "kernel-home",
    target_kind: "workflow_endpoint",
    session_id: "room",
    workflow_id: "workflow",
    publication_id: "publication",
    endpoint_id: "entry",
    queue_id: "queue",
    source_available: false,
    source_kernel_id: "kernel-home",
    agent_id: null,
    trigger_id: null,
  }
  const subOfflinePeer = {
    ...subEnded,
    subscription_id: "sub-cedar",
    source_id: "wf_source_cedar_111",
    source_kernel_id: "kernel-cedar",
  }
  const subDeleted = {
    ...subEnded,
    subscription_id: "sub-deleted",
    source_id: "wf_source_deleted_888",
  }
  const inventory = await notificationInventory(async request => {
    if (request.ListWorkflowNotifications) {
      return {
        WorkflowNotifications: {
          sources: [workflow, endedSource, offlinePeerWorkflow, offlinePeerUnsubWorkflow],
          subscriptions: [subEnded, subOfflinePeer, subDeleted],
          diagnostics: [],
        },
      }
    }
    if (request.ListAppInstallations) return { AppInstallationsListed: { installations: [], next_cursor: null } }
    throw Error("unexpected request")
  }, "room", true)

  // Picker must not offer the ended own-machine Room's unavailable workflow,
  // while workflows of an offline second machine stay in the picker (both unsubscribed and subscribed).
  assert.ok(
    !inventory.sources.some(s => s.id === "wf_source_ended_999"),
    `ended Room workflow must not appear in picker sources: ${JSON.stringify(inventory.sources)}`,
  )
  const peerSubRow = inventory.sources.find(s => s.id === "wf_source_cedar_111")
  assert.ok(peerSubRow, "subscribed workflow of an offline peer machine must stay in picker sources")
  assert.equal(peerSubRow?.available, false)
  assert.equal(peerSubRow?.name, "cedar-nightly")
  const peerUnsubRow = inventory.sources.find(s => s.id === "wf_source_cedar_222")
  assert.ok(peerUnsubRow, "unsubscribed workflow of an offline peer machine must stay in picker sources")
  assert.equal(peerUnsubRow?.available, false)

  // Existing subscriptions in workflow notification settings must keep readable names,
  // show as unavailable, and retain their detach action — never showing a raw source_id.
  const bindings = endpointNotificationBindings(inventory, "room", "workflow", "entry", [{ id: "publication", workflow_id: "workflow" }])
  assert.equal(bindings.length, 3)
  const endedBinding = bindings.find(b => b.id === "sub-ended")
  assert.equal(endedBinding?.source.name, "stale-workflow")
  assert.equal(endedBinding?.source.available, false)
  assert.deepEqual(endedBinding?.remove, { DetachWorkflowNotification: { session_id: "room", subscription_id: "sub-ended" } })

  const peerBinding = bindings.find(b => b.id === "sub-cedar")
  assert.equal(peerBinding?.source.name, "cedar-nightly")
  assert.equal(peerBinding?.source.available, false)

  const deletedBinding = bindings.find(b => b.id === "sub-deleted")
  assert.notEqual(deletedBinding?.source.name, "wf_source_deleted_888", "deleted Room subscription must never show raw source_id")
  assert.equal(deletedBinding?.source.name, "Removed workflow")
  assert.equal(deletedBinding?.source.available, false)
  assert.deepEqual(deletedBinding?.remove, { DetachWorkflowNotification: { session_id: "room", subscription_id: "sub-deleted" } })
})

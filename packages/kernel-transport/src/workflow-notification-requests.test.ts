// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { attachWorkflowNotificationRequest, listWorkflowNotificationsRequest, registerWorkflowNotificationSourceRequest, detachWorkflowNotificationRequest, configureAppAutomationRequest, kernelSupportsWorkflowNotifications } from "./kernel-requests.js"

test("notification builders match the current exit-scoped, queue-only protocol", () => {
  assert.deepEqual(attachWorkflowNotificationRequest("s", "src", "pub"), { AttachWorkflowNotification: { session_id: "s", source_id: "src", publication_ref: "pub" } })
  assert.deepEqual(registerWorkflowNotificationSourceRequest("s", "w", "exit", true), { RegisterWorkflowNotificationSource: { session_id: "s", workflow_ref: "w", exit_node_id: "exit", enabled: true } })
  assert.deepEqual(listWorkflowNotificationsRequest("s"), { ListWorkflowNotifications: { session_id: "s" } })
  assert.deepEqual(detachWorkflowNotificationRequest("s", "sub"), { DetachWorkflowNotification: { session_id: "s", subscription_id: "sub" } })
  assert.equal(kernelSupportsWorkflowNotifications(997), false)
  assert.equal(kernelSupportsWorkflowNotifications(998), true)
  assert.equal(kernelSupportsWorkflowNotifications(999), true)
  assert.deepEqual(configureAppAutomationRequest({ installationId: "app", automationId: "a", expectedRevision: 0, eventName: "changed", sessionId: "s", publicationRef: "p" }).ConfigureAppAutomation, { installation_id: "app", automation_id: "a", expected_revision: 0, event_name: "changed", session_id: "s", publication_ref: "p", queue_ref: null, scheduled: false })
})

import * as shared from "@chariox/kernel-client/notifications"

test("the web transport uses the same builders as the machine client", () => {
  assert.equal(attachWorkflowNotificationRequest, shared.attachWorkflowNotificationRequest)
  assert.equal(registerWorkflowNotificationSourceRequest, shared.registerWorkflowNotificationSourceRequest)
  assert.equal(listWorkflowNotificationsRequest, shared.listWorkflowNotificationsRequest)
  assert.equal(detachWorkflowNotificationRequest, shared.detachWorkflowNotificationRequest)
  assert.equal(configureAppAutomationRequest, shared.configureAppAutomationRequest)
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import {
  changeNotificationSubscriberRequest, listNotificationSubscriptionsRequest, pauseNotificationSubscriptionRequest, readNotificationSubscriptions, readNotificationTrace,
  readNotificationTest, readNotificationTraceRequest, removeNotificationSubscriptionRequest, setNotificationSubscriptionModeRequest, testNotificationSubscriptionRequest,
} from "./notification-subscriptions.js"

const subscription = (id: string, extra: Record<string, unknown> = {}) => ({
  subscription_id: id, source_id: "src-1", owner_user_id: "owner", created_by_user_id: "owner", target_kernel_id: "k1", target_kind: "agent", session_id: "room-1",
  workflow_id: "", publication_id: "trig-1", endpoint_id: "agent-1", queue_id: "q", source_available: true, source_kernel_id: "k2", agent_id: "agent-1", ...extra,
})
const source = { kind: "app_event", source_id: "src-1", kernel_id: "k2", session_id: "room-9", workflow_id: "", exit_node_id: "", exit_ordinal: 0, name: "pull_request", display_name: "GitHub: pull request", available: true,
  options: [{ name: "number", label: "PR number", kind: { kind: "integer" } }] }
const row = (id: string, extra: Record<string, unknown> = {}) => ({ subscription: subscription(id), source, subscriber_name: "Reviewer", prompt: "Review the PR", options: [{ name: "number", value: 976 }], once: true, paused: false,
  fired: 2, last_fired_at_ms: 5_000, loop_stopped_at_ms: null, responsible_for: null, health: "ok", ...extra })

test("NC-09 / NC-06 / NC-23 the kernel's subscriptions read with the options they picked in the source's words, and the workflows the person answers for", () => {
  const read = readNotificationSubscriptions({ NotificationSubscriptions: {
    subscriptions: [
      row("sub-1"),
      row("sub-2", { subscription: subscription("sub-2", { target_kind: "workflow_endpoint", workflow_id: "w9", agent_id: undefined }), subscriber_name: "release-pipeline", prompt: null, options: [], once: false, paused: true, health: "paused" }),
      row("sub-3", { source: null, health: "source_gone", responsible_for: "nightly-digest", last_fired_at_ms: null }),
      row("sub-4", { health: "options_changed", options: [{ name: "branch", value: "main" }] }),
      { subscription: { subscription_id: "broken" } },
    ],
    responsibilities: [{ session_id: "room-1", workflow_id: "w1", workflow_name: "release-pipeline", fired: 3, last_fired_at_ms: 7_000 }, { session_id: "room-1" }],
  } })
  assert.deepEqual(read?.subscriptions.map(entry => [entry.subscriptionId, entry.target, entry.subscriberName, entry.source?.name ?? null, entry.source?.kernelId ?? null, entry.filter, entry.prompt, entry.once, entry.paused, entry.fired, entry.lastFiredAtMs, entry.responsibleFor, entry.health]), [
    ["sub-1", { kind: "agent", agentId: "agent-1" }, "Reviewer", "GitHub: pull request", "k2", ["PR number 976"], "Review the PR", true, false, 2, 5_000, null, "ok"],
    ["sub-2", { kind: "workflow", workflowId: "w9" }, "release-pipeline", "GitHub: pull request", "k2", [], null, false, true, 2, 5_000, null, "paused"],
    ["sub-3", { kind: "agent", agentId: "agent-1" }, "Reviewer", null, null, ["number 976"], "Review the PR", true, false, 2, null, "nightly-digest", "source_gone"],
    ["sub-4", { kind: "agent", agentId: "agent-1" }, "Reviewer", "GitHub: pull request", "k2", ["branch main"], "Review the PR", true, false, 2, 5_000, null, "options_changed"],
  ], "an option the source no longer declares, or a gone source's, reads in its own name")
  assert.equal(read?.subscriptions[0]?.source?.sourceId, "src-1", "the kernel's source id rides with the name")
  assert.deepEqual(read?.subscriptions[0]?.roomId, "room-1")
  assert.deepEqual(read?.responsibilities, [{ roomId: "room-1", workflowId: "w1", workflowName: "release-pipeline", fired: 3, lastFiredAtMs: 7_000 }])
  assert.equal(readNotificationSubscriptions({ PersonInbox: {} }), null)
})

test("NC-10 / NC-06 a dry run's words and a subscription's trace read as the kernel wrote them", () => {
  assert.equal(readNotificationTest({ NotificationSubscriptionTested: { result: "\"PR #976\" would wake Reviewer. Nothing was sent." } }), "\"PR #976\" would wake Reviewer. Nothing was sent.")
  assert.equal(readNotificationTest({ NotificationSubscriptions: {} }), null)
  assert.deepEqual(readNotificationTrace({ NotificationTrace: { subscription_id: "sub-1", lines: [
    { occurrence_id: "o2", at_ms: 9_000, outcome: "delivered", title: "PR #976 review requested", detail: null, turn: { agent_id: "agent-2", prompt_id: "prompt-7" } },
    { occurrence_id: "o1", at_ms: 8_000, outcome: "filtered", title: "PR #975 review requested", detail: "Not PR number 976", turn: null },
    { occurrence_id: "o0", at_ms: 7_000, outcome: "exploded", title: "?" },
  ] } }), [
    { occurrenceId: "o2", atMs: 9_000, outcome: "delivered", title: "PR #976 review requested", detail: null, turn: { agentId: "agent-2", promptId: "prompt-7" } },
    { occurrenceId: "o1", atMs: 8_000, outcome: "filtered", title: "PR #975 review requested", detail: "Not PR number 976", turn: null },
  ])
})

test("an agent's subscription reads its queue or steer mode; a workflow's and an unknown word read none", () => {
  const read = readNotificationSubscriptions({ NotificationSubscriptions: { subscriptions: [row("sub-1", { mode: "steer" }), row("sub-2", { mode: "queue" }), row("sub-3"), row("sub-4", { mode: "interrupt" })], responsibilities: [] } })
  assert.deepEqual(read?.subscriptions.map(entry => entry.mode), ["steer", "queue", null, null])
})

test("NC-09 / NC-10 / NC-11 the requests that list, pause, test, trace, move and remove a subscription", () => {
  assert.deepEqual(listNotificationSubscriptionsRequest(), { ListNotificationSubscriptions: null })
  assert.deepEqual(pauseNotificationSubscriptionRequest("sub-1", true), { UpdateNotificationSubscription: { subscription_id: "sub-1", change: { paused: { paused: true } } } })
  assert.deepEqual(changeNotificationSubscriberRequest("sub-1", "agent-2"), { UpdateNotificationSubscription: { subscription_id: "sub-1", change: { subscriber: { agent_id: "agent-2" } } } })
  assert.deepEqual(setNotificationSubscriptionModeRequest("sub-1", "steer"), { UpdateNotificationSubscription: { subscription_id: "sub-1", change: { mode: { mode: "steer" } } } })
  assert.deepEqual(removeNotificationSubscriptionRequest("sub-1"), { RemoveNotificationSubscription: { subscription_id: "sub-1" } })
  assert.deepEqual(testNotificationSubscriptionRequest("sub-1"), { TestNotificationSubscription: { subscription_id: "sub-1" } })
  assert.deepEqual(readNotificationTraceRequest("sub-1"), { ReadNotificationTrace: { subscription_id: "sub-1" } })
})

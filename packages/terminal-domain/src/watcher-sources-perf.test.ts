// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { WatcherSummary, WorkflowNotificationSubscription } from "@chariox/kernel-client/notifications"
import type { KernelId, KernelRequest } from "./platform/kernel-link.js"
import { startKernelWatcherSources, type Follower } from "./watcher-sources.js"

test("KernelWatcherSources.turnOn diffs followers in O(F1 + F2) via Set instead of O(F1 * F2)", async () => {
  const count = 60
  let followerAgentReads = 0
  const followers: Follower[] = Array.from({ length: count }, (_, i) => {
    const agentId = `agent-${i}`
    const f = { roomId: `room-${i}` }
    Object.defineProperty(f, "agentId", {
      enumerable: true,
      get() { followerAgentReads += 1; return agentId },
    })
    return f as unknown as Follower
  })
  const following: WorkflowNotificationSubscription[] = Array.from({ length: count }, (_, i) => ({
    subscription_id: `sub-${i}`,
    source_id: "watcher_w1",
    source_kernel_id: "studio",
    target_kernel_id: "studio",
    session_id: `room-${count - 1 - i}`,
    agent_id: `agent-${count - 1 - i}`,
  })) as WorkflowNotificationSubscription[]
  const watcher = {
    watcher_id: "w1",
    source_id: "watcher_w1",
    kernel_id: "studio",
    session_id: "room-0",
    state: "active",
    manifest: { name: "Price Watch" },
  } as WatcherSummary

  const sent: KernelRequest[] = []
  const api = startKernelWatcherSources(async (_kernelId, request) => {
    sent.push(request)
    return { Watcher: {} }
  })

  await api.turnOn("studio" as KernelId, watcher, "Price Watch", followers, following)
  assert.equal(sent.length, 0)
  assert.ok(followerAgentReads <= count * 4, `expected <= ${count * 4} follower.agentId reads (O(F1 + F2)), got ${followerAgentReads}`)
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { WatcherSummary, WorkflowNotificationSubscription } from "@chariox/kernel-client/notifications"

import type { KernelId, KernelRequest } from "./platform/kernel-link.js"
import { startKernelWatcherSources } from "./watcher-sources.js"

const studio = "studio" as KernelId
const watcher = (id: string, room: string) => ({ watcher_id: id, source_id: `watcher_${id}`, kernel_id: "studio", session_id: room }) as WatcherSummary
const follower = (sourceId: string, kernel: string, room: string, agentId: string) =>
  ({ subscription_id: `sub-${agentId}-${room}`, source_id: sourceId, source_kernel_id: "studio", target_kernel_id: kernel, session_id: room, agent_id: agentId }) as WorkflowNotificationSubscription

// As the kernel answers its owner's list: its watchers and every follower of them it holds.
function sources(reply: () => Record<string, unknown>) {
  const sent: KernelRequest[] = []
  return { sent, sources: startKernelWatcherSources(async (_kernelId, request: KernelRequest) => { sent.push(request); return reply() }) }
}

test("a source's followers are read from the kernel that runs it: on another kernel, and after the Room that made it was deleted", async () => {
  const followers = [follower("watcher_w1", "studio", "room-2", "ops"), follower("watcher_w1", "laptop", "room-b", "reviewer")]
  const { sent, sources: read } = sources(() => ({ Watchers: { watchers: [watcher("w1", "room-gone")], followers } }))
  const listed = await read.read(studio)
  assert.deepEqual(listed.watchers.map(entry => entry.watcher_id), ["w1"])
  assert.deepEqual(listed.subscriptions, followers)
  assert.deepEqual(sent, [{ Watcher: { list: {} } }], "one request, no Room is read")
})

test("a list without its followers fails, so the last-known sources stay", async () => {
  await assert.rejects(sources(() => ({ Watchers: { watchers: [watcher("w1", "room-1")] } })).sources.read(studio), /did not list its sources/)
})

test("a read that cannot reach the kernel fails, so the last-known sources stay", async () => {
  await assert.rejects(sources(() => { throw new Error("The machine is not connected.") }).sources.read(studio), /not connected/)
})

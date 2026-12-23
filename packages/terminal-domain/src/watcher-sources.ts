// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// NC-13 / NC-18: the watchers a kernel runs and who follows them, as the Notification center's Sources show them. The kernel owns both;
// this reads them and sends the person's changes.
import {
  activateWatcherRequest, checkWatcherNowRequest, createAgentNotificationTriggerRequest, detachWorkflowNotificationRequest, listWatchersRequest,
  pauseWatcherRequest, removeWatcherRequest, renameWatcherRequest, type WatcherSummary, type WorkflowNotificationSubscription,
} from "@chariox/kernel-client/notifications"
import type { OutlineKernel } from "./navigator/outline.js"
import type { KernelId, KernelRequest } from "./platform/kernel-link.js"

export const kernelRunsWatchers = (kernel: OutlineKernel): boolean => kernel.connectivity.state === "connected"

export interface KernelSources { readonly watchers: readonly WatcherSummary[]; readonly subscriptions: readonly WorkflowNotificationSubscription[] }


export interface Follower { readonly roomId: string; readonly agentId: string }

type Request = (kernelId: KernelId, request: KernelRequest) => Promise<Record<string, unknown>>

export interface KernelWatcherSources {
  read(kernelId: KernelId): Promise<KernelSources>
  checkNow(kernelId: KernelId, watcherId: string): Promise<void>
  pause(kernelId: KernelId, watcherId: string, paused: boolean): Promise<void>
  remove(kernelId: KernelId, watcherId: string): Promise<void>
  /** Names it, has exactly the chosen agents follow it (`following` are its agent followers now) and turns it on: the creation screen's Turn on and Keep it. */
  turnOn(kernelId: KernelId, watcher: WatcherSummary, name: string, followers: readonly Follower[], following: readonly WorkflowNotificationSubscription[]): Promise<void>
}

export function startKernelWatcherSources(request: Request): KernelWatcherSources {
  const watcher = async (kernelId: KernelId, value: KernelRequest) => {
    const reply = await request(kernelId, value)
    if (!("Watcher" in reply) && !("WatcherRemoved" in reply)) throw new Error("The machine did not confirm the change to the source.")
  }
  return {
    async read(kernelId) {
      const listed = (await request(kernelId, listWatchersRequest())).Watchers as { watchers?: WatcherSummary[]; followers?: WorkflowNotificationSubscription[] } | undefined
      if (!listed?.watchers || !listed.followers) throw new Error("The machine did not list its sources.")
      // The kernel that runs a source holds its followers wherever they are: in any Room, on any kernel, after the Room that made it is deleted.
      return { watchers: listed.watchers, subscriptions: listed.followers }
    },
    checkNow: (kernelId, watcherId) => watcher(kernelId, checkWatcherNowRequest(watcherId)),
    pause: (kernelId, watcherId, paused) => watcher(kernelId, pauseWatcherRequest(watcherId, paused)),
    remove: (kernelId, watcherId) => watcher(kernelId, removeWatcherRequest(watcherId)),
    async turnOn(kernelId, made, name, followers, following) {
      if (name !== made.manifest.name) await watcher(kernelId, renameWatcherRequest(made.watcher_id, name))
      const followerKey = (roomId: string, agentId: string) => `${roomId}\u001f${agentId}`
      const followerSet = new Set<string>()
      for (const follower of followers) followerSet.add(followerKey(follower.roomId, follower.agentId))
      const followingSet = new Set<string>()
      for (const entry of following) {
        if (entry.agent_id !== undefined) followingSet.add(followerKey(entry.session_id, entry.agent_id))
      }
      for (const entry of following) {
        if (entry.agent_id !== undefined && followerSet.has(followerKey(entry.session_id, entry.agent_id))) continue
        const reply = await request(kernelId, detachWorkflowNotificationRequest(entry.session_id, entry.subscription_id))
        if (!("WorkflowNotificationDetached" in reply)) throw new Error("The machine did not remove the follower. Try again.")
      }
      for (const follower of followers) {
        if (followingSet.has(followerKey(follower.roomId, follower.agentId))) continue
        const reply = await request(kernelId, createAgentNotificationTriggerRequest({ sessionId: follower.roomId, agentId: follower.agentId, source: { workflow: { source_id: made.source_id } } }))
        if (!("AgentTriggerCreated" in reply)) throw new Error("The machine did not add the follower. Try again.")
      }
      if (made.state !== "active") await watcher(kernelId, activateWatcherRequest(made.watcher_id))
    },
  }
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Track disconnected targets across clients sharing this page.
const awayRefs = new Set<string>()

export function markKernelTargetAway(ref: string): void { awayRefs.add(ref) }

export function clearKernelTargetAway(ref: string): void { awayRefs.delete(ref) }

export function isKernelTargetAway(ref: string): boolean { return awayRefs.has(ref) }

/** The relay or control plane says the kernel target is away (restarting), not that a request failed. */
export function isKernelTargetAwayMessage(message: string): boolean {
  return /target daemon (?:is not connected|disconnected)|code=target_(?:not_connected|disconnected)|Selected relay kernel target is (?:not online|stale|draining)|No fresh online relay kernel target|No local relay kernel target matches the requested daemon id or alias/i.test(message)
}

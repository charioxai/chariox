// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy helper for ending an active owner-view watcher; deep-imported by shell-ui-actions only so it stays out of the first load.
import type { KernelChangeResult, Navigator } from "../navigator/navigator.js"

/** Ends an active owner-view screen share for an agent on a kernel. */
export async function endOwnerViewSession(navigator: Pick<Navigator, "requestKernel">, kernelId: Parameters<Navigator["requestKernel"]>[0], agentId: string): Promise<KernelChangeResult> {
  try {
    const reply = await navigator.requestKernel(kernelId, { OwnerView: { operation: "end", agent_id: agentId } })
    return "OwnerViewStatus" in reply ? { changed: true } : { changed: false, reason: "The kernel did not confirm that the view ended." }
  } catch (error) {
    return { changed: false, reason: error instanceof Error ? error.message : String(error) }
  }
}

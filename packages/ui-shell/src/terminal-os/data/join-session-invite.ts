// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId, Navigator } from "@chariox/terminal-domain"

export interface SessionInviteJoin {
  readonly userId: string
  readonly localToken: string
}

/** Joins a local Room invite through the data plane and returns the Room alias when present. */
export async function joinSessionInvite(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  sessionId: string,
  join: SessionInviteJoin,
): Promise<string | null> {
  const joined = await navigator.requestKernel(kernelId, {
    JoinSessionInvite: { invite_token: join.localToken, user_id: join.userId },
  })
  const session = (joined.SessionInviteJoined as { session?: { id?: unknown; alias?: unknown } } | undefined)?.session
  if (session?.id !== sessionId) throw new Error("The machine did not join this invite.")
  return typeof session.alias === "string" ? session.alias : null
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// An agent being created shows at once as a stand-in. This says which agent each stand-in became, and which agents wait behind one.
import { useMemo, useRef } from "react"

/** An agent the person asked for: the machine's answer brings its id. */
export interface Spawn { readonly seq: number; readonly failed: boolean; readonly agentId?: string }

export const standInId = (seq: number) => `pending-spawn:${seq}`

export interface StandIns {
  /** Each stand-in whose agent is known, and that agent. */
  readonly became: ReadonlyMap<string, string>
  /** The agents the Room lists that are not drawn yet. */
  readonly waiting: ReadonlySet<string>
}

const nobody: ReadonlySet<string> = new Set()

/**
 * The Room can list a new agent before the machine answers who was made. Until the answer that agent waits behind the stand-in: drawn beside it, it
 * would push the other panes aside and then slide into the place it already had.
 */
export function useStandIns(
  spawns: readonly Spawn[],
  listed: readonly string[],
  ready: boolean,
  observed?: ReadonlyMap<string, string>,
): StandIns {
  const seen = useRef<ReadonlyMap<string, string>>(new Map())
  const became = useMemo(() => {
    const fresh: [string, string][] = []
    for (const row of spawns) {
      if (row.agentId && seen.current.get(standInId(row.seq)) !== row.agentId) fresh.push([standInId(row.seq), row.agentId])
    }
    if (observed) {
      for (const [key, agentId] of observed) {
        if (seen.current.get(key) !== agentId) fresh.push([key, agentId])
      }
    }
    return fresh.length === 0 ? seen.current : new Map([...seen.current, ...fresh])
  }, [spawns, observed, observed?.size])
  seen.current = became
  const unanswered = spawns.some(row => !row.failed && !row.agentId)
  const before = useRef<ReadonlySet<string> | null>(null)
  if (!unanswered) before.current = ready ? new Set(listed) : null
  const waiting = useMemo(() => {
    const known = unanswered ? before.current : null
    if (known === null) return nobody
    const made = new Set(became.values()), held = listed.filter(id => !known.has(id) && !made.has(id))
    return held.length === 0 ? nobody : new Set(held)
  }, [listed, unanswered, became])
  return useMemo(() => ({ became, waiting }), [became, waiting])
}

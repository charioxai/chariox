// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A page that starts while a call rings: the first answer of its own machine names the call, seconds before the Inbox is there.
import { useCallback, useEffect, useMemo, useRef, useState } from "react"
import { deviceLockResource, personInboxResource, type KernelId, type OutlineKernel, type PersonInbox } from "@chariox/terminal-domain"

import { inboxEntries, type InboxEntry } from "./use-person-inbox.js"
import { useOptionalHolders, useOptionalResource } from "./use-resource.js"

/** How long a call is shown on the first answer alone. After that nobody knows whether it still rings. */
export const startingCallMs = 10_000

const none: readonly InboxEntry[] = []

export interface StartingCalls {
  /** The calls the first answer named, until this machine's own Inbox is there. */
  readonly entries: readonly InboxEntry[]
  /** The same call in the Inbox, once that is there; null when the call is over or the Inbox does not come in time. */
  confirmed(entry: InboxEntry): Promise<InboxEntry | null>
}

/** The machine whose first answer said that this screen is locked, until its live lock is there or cannot be expected any more. */
export function useStartingLock(locked: boolean, kernelId: KernelId | null): KernelId | null {
  const heard = useOptionalHolders(deviceLockResource).some(holder => holder.kernel === kernelId)
  const [late, setLate] = useState(false)
  const starting = locked && !heard && !late
  useEffect(() => {
    if (!starting) return
    const timer = setTimeout(() => setLate(true), startingCallMs)
    return () => clearTimeout(timer)
  }, [starting])
  return starting ? kernelId : null
}

/** `named`: the Inbox cards of the first answer, as the machine sent them. `ringing`: the calls of the Inbox. */
export function useStartingCalls(named: unknown, kernelId: KernelId | null, kernels: readonly OutlineKernel[], ringing: readonly InboxEntry[]): StartingCalls {
  const [startedAt] = useState(() => Date.now())
  const [inbox] = useState<PersonInbox | null>(() => {
    const read = Array.isArray(named) && named.length > 0 ? personInboxResource.sanitize({ cards: named }) : undefined
    const cards = read?.cards.filter(card => card.kind === "needs_you" && card.interaction.cardType === "incoming_call") ?? []
    return read && cards.length > 0 ? { ...read, cards } : null
  })
  const [late, setLate] = useState(false)
  // An Inbox remembered from the last visit has no questions in it: only one this page heard decides, also when it says the same.
  const known = useOptionalResource(personInboxResource, kernelId, undefined)
  const heard = known.state === "data" && known.fresh
  const over = inbox === null || heard || late
  useEffect(() => {
    if (over) return
    const timer = setTimeout(() => setLate(true), Math.max(0, startedAt + startingCallMs - Date.now()))
    return () => clearTimeout(timer)
  }, [over, startedAt])
  const kernel = over ? undefined : kernels.find(candidate => candidate.id === kernelId)
  const entries = useMemo(() => inbox && kernel
    ? inboxEntries([kernel], new Map([[kernel.id, inbox]]), startedAt).map(entry => ({ ...entry, reconnecting: false, answerable: true }))
    : none, [inbox, kernel, startedAt])

  const waiting = useRef<{ readonly key: string; readonly settle: (entry: InboxEntry | null) => void }[]>([])
  useEffect(() => {
    if (!over) return
    const live = waiting.current.map(({ key, settle }) => ({ settle, entry: ringing.find(entry => entry.key === key) }))
    // The Inbox can be drawn a moment before its machine counts as connected.
    const settled = live.map(({ entry }) => late || !entry || entry.answerable)
    waiting.current = waiting.current.filter((_, index) => !settled[index])
    live.forEach(({ settle, entry }, index) => { if (settled[index]) settle(entry?.answerable ? entry : null) })
  }, [over, late, ringing])
  useEffect(() => () => { for (const { settle } of waiting.current.splice(0)) settle(null) }, [])
  const starting = useRef(entries)
  starting.current = entries
  const confirmed = useCallback((entry: InboxEntry) => starting.current.some(({ key }) => key === entry.key)
    ? new Promise<InboxEntry | null>(settle => { waiting.current.push({ key: entry.key, settle }) })
    : Promise.resolve(entry), [])
  return useMemo(() => ({ entries, confirmed }), [entries, confirmed])
}

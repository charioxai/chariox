// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useRef } from "react"
import { claimForeground, claimedForeground, rememberBeforeCard, restoreAfterCard } from "../kernel-browser/foreground-claim.js"

type ShowClient = Parameters<typeof claimForeground>[0]

/**
 * Rows 497/489: a card's page view mounts only when the person opens the card (an agent raising it shows the row
 * only), so opening it claims Chrome's one window for the card's Tab (foreground-claim.ts). A reconnect (a hot reload
 * hands the card a new client, a restart a new generation and Chrome restores its own first Tab) claims again, once the
 * card's page view shows (`shown`), only if this Tab was the person's last choice.
 * A popup the card's page opens (shown in the card while it lives) and its opener are one choice of the card's.
 * The returned handler is the person pointing at or typing in the card again after using another surface. When the card
 * closes, the window goes back to what the person had chosen before opening it (unless they chose something else since).
 */
export function useCardForeground(client: ShowClient | null, tabId: string, generation: number, shown: boolean): () => void {
  const opened = useRef(false), latest = useRef({ client, tabId }), owned = useRef(new Set<string>())
  latest.current = { client, tabId }
  useEffect(() => {
    owned.current.add(tabId)
    if (!client) return
    const first = !opened.current
    opened.current = true
    if (first) rememberBeforeCard(tabId)
    if (first || shown && claimedForeground() === tabId) void claimForeground(client, tabId, generation, true)
  }, [client, tabId, generation, shown])
  useEffect(() => () => { if (opened.current) void restoreAfterCard(latest.current.client, [...owned.current]) }, [])
  return useCallback(() => { void claimForeground(client, tabId, generation) }, [client, tabId, generation])
}

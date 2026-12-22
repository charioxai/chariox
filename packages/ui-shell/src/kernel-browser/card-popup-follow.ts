// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/**
 * Row 545: a person card shows one tab of the kernel browser. A popup that tab opens (Google sign-in, an OAuth window)
 * is shown in the card while it lives, and the card returns to its own tab when the popup closes, as a window follows
 * the popups its page opened. Only a popup whose opener is the card's tab is followed: another window's popup never
 * moves the card. Row 666: a card raised while its page's popup is open (the agent opened the sign-in, then asked the
 * person on the page) shows that popup (the one in front, else the newest); a popup that was open when the card started
 * and was closed or left is not followed again when it comes to the front later.
 */
export type CardTabs = { readonly tabs: readonly { readonly tab_id: string; readonly opener_tab_id?: string | null }[]; readonly active_tab_id?: string | null }

export function cardPopupFollow(opener: string): (state: CardTabs) => string {
  let known: Set<string> | null = null
  let shown = opener
  return state => {
    const listed = new Set<string>()
    const tabs = state.tabs
    const activeId = state.active_tab_id
    let activeMatchId: string | undefined
    let fallbackId: string | undefined
    for (let i = 0; i < tabs.length; i += 1) {
      const tab = tabs[i]!
      const id = tab.tab_id
      listed.add(id)
      if (tab.opener_tab_id !== opener) continue
      if (known === null) {
        if (activeMatchId === undefined && id === activeId) activeMatchId = id
        fallbackId = id
      } else if (!known.has(id)) {
        if (activeMatchId === undefined && id === activeId) activeMatchId = id
        if (activeId === opener) fallbackId = id
      }
    }
    const freshId = activeMatchId ?? fallbackId
    known = listed
    if (shown !== opener && !listed.has(shown)) shown = opener
    if (freshId !== undefined) shown = freshId
    return shown
  }
}

export type CardPopup = { readonly tab_id: string; readonly document_id: string; readonly url: string }
type StateReader = { send<T>(request: unknown, options?: { timeoutMs?: number; retryOnTimeout?: boolean }): Promise<T> }

function samePopup(a: CardPopup | null, b: CardPopup | null): boolean {
  if (a === b) return true
  if (!a || !b) return false
  return a.tab_id === b.tab_id && a.document_id === b.document_id && a.url === b.url
}

/** Reads the kernel browser's tab list every 2 s (single-flight) and reports popup changes (null: the card's own tab). */
export function watchCardPopups(client: StateReader, tab: string, generation: number, shown: (popup: CardPopup | null) => void): () => void {
  const follow = cardPopupFollow(tab)
  let stopped = false
  let timer: ReturnType<typeof setTimeout> | undefined
  let emitted = false
  let last: CardPopup | null = null
  const schedule = () => {
    if (stopped || (typeof document !== "undefined" && document.hidden)) return
    clearTimeout(timer)
    timer = setTimeout(() => { timer = undefined; void read() }, 2000)
  }
  const read = async () => {
    try {
      const reply = await client.send<{ KernelBrowser?: { result?: CardTabs & { generation?: number; tabs: readonly { tab_id: string; document_id?: string; url?: string }[] } } }>({ KernelBrowser: { command: { op: "state" } } }, { timeoutMs: 8000, retryOnTimeout: false })
      const result = reply?.KernelBrowser?.result
      if (stopped || !result || !Array.isArray(result.tabs) || result.generation !== generation) return
      const id = follow(result)
      let found: { tab_id: string; document_id?: string; url?: string } | undefined
      if (id !== tab) {
        const tabs = result.tabs
        for (let i = 0; i < tabs.length; i += 1) {
          const item = tabs[i]!
          if (item.tab_id === id) { found = item; break }
        }
      }
      const next: CardPopup | null = !found ? null : { tab_id: id, document_id: found.document_id ?? "", url: found.url ?? "" }
      if (!emitted || !samePopup(last, next)) {
        emitted = true
        last = next
        shown(next)
      }
    } catch { /* the next read tries again; the page view reports its own failure */ }
    finally { schedule() }
  }
  const hidden = () => typeof document !== "undefined" && document.hidden
  const onVisibility = () => { clearTimeout(timer); timer = undefined; if (!hidden()) void read() }
  if (typeof document !== "undefined") document.addEventListener("visibilitychange", onVisibility)
  if (!hidden()) void read()
  return () => { stopped = true; if (typeof document !== "undefined") document.removeEventListener("visibilitychange", onVisibility); clearTimeout(timer); timer = undefined }
}

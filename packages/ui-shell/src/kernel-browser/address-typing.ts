// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { isBlankPage, shownPageOfTab, staysOnSite, type AddressedTyping } from "../kernel/mirror-input-page.js"
import { browserKeyInput } from "./input.js"

const MAX_KEYS = 256, MAX_AGE_MS = 60_000

/** The page an address opened. No document: the tab is new and does not name its page yet, so it is the tab's first one. */
export interface OpenedPage { tab_id: string; document_id?: string }

/** Enter in the address bar leaves the focus on the Browser window until the page takes it. What the person types there is for the
 *  page this address opens: it waits until the tab shows that page and goes to no other one. `opened` answers with that page, or
 *  with nothing when the address opened none. Returns the end of the wait: another address, or the window went away. */
export function typeAfterAddress(browser: HTMLElement, opened: Promise<OpenedPage | undefined>): () => void {
  const view = browser.ownerDocument.defaultView!, typed: AddressedTyping["typed"] = []
  let ended = false, release = () => {}
  const end = () => { ended = true; clearTimeout(timer); view.removeEventListener("keydown", onKey, true); release() }
  const timer = setTimeout(() => end(), MAX_AGE_MS)
  const onKey = (event: KeyboardEvent) => {
    if (event.target !== browser || event.ctrlKey || event.metaKey || event.altKey || event.isComposing || event.key === "Tab") return
    // Escape gives up the page, and with it what was typed for it.
    if (event.key === "Escape") { typed.length = 0; return }
    const action = browserKeyInput(event.key)
    if (!action) return
    // The copy still on screen also keeps what is typed on the window, for its own page: this key is not for that one.
    event.preventDefault(); event.stopPropagation()
    if (typed.length < MAX_KEYS) typed.push(action)
  }
  view.addEventListener("keydown", onKey, true)
  void opened.then(page => {
    if (ended) return
    if (!page) { end(); return }
    const tab = shownPageOfTab(page.tab_id), before = tab.document_id
    const addressed: AddressedTyping = {
      typed,
      reach: shown => shown === page.document_id ? "arrived"
        : shown === before || isBlankPage(shown) ? "waits"
          : !page.document_id || staysOnSite(page.document_id, shown) ? "arrived" : "other_page",
      end,
    }
    tab.addressed = addressed
    release = () => { if (tab.addressed === addressed) tab.addressed = undefined }
    tab.showing?.()
  }, end)
  return end
}

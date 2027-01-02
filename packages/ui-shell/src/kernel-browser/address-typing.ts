// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { isBlankPage, isPageOfSite, shownPageOfTab, siteOf, staysOnSite, type AddressedTyping } from "../kernel/mirror-input-page.js"
import { browserKeyInput } from "./input.js"

const MAX_KEYS = 256, MAX_AGE_MS = 60_000
/** Told to a Browser window whose letters stopped waiting: the page may take its focus now. */
export const addressTypingEnded = "chariox:address-typing-ended"
const waiting = new WeakSet<Element>()
/** Letters typed after an address still wait in this window. It keeps the focus so that the next letter goes behind them. */
export const addressTypingWaits = (browser: Element | null | undefined): boolean => !!browser && waiting.has(browser)

// A start page that paints after Enter may temporarily receive the Browser window's focus.
// Only one copy can take it. The address can still be refused or expire before the next copy paints.
export type AddressFocus = (document: string) => boolean
const opening = new WeakMap<Element, AddressFocus>()
export function takeAddressFocus(browser: Element): AddressFocus | undefined {
  const focus = opening.get(browser)
  opening.delete(browser)
  return focus
}

/** The page an address opened. No document: the tab is new and does not name its page yet, so it is the tab's first one.
 *  A slow page can still carry the document before it: then its address says which site its letters are for.
 *  Only an address: it got no answer in time, and a page of its site can still open. */
export interface OpenedPage {
  tab_id: string; document_id?: string; url?: string
  /** The page the tab had before this address. It never gets these letters. */
  left?: string
}

/** Enter in the address bar leaves the focus on the Browser window until the page takes it. What the person types there is for the
 *  page this address opens: it waits until the tab shows that page and goes to no other one. `opened` answers with that page, or
 *  with nothing when the address opened none. Returns the end of the wait: another address, or the window went away. */
export function typeAfterAddress(browser: HTMLElement, opened: Promise<OpenedPage | undefined>): () => void {
  const view = browser.ownerDocument.defaultView! as Window & typeof globalThis, typed: AddressedTyping["typed"] = []
  let ended = false, cancelled = false, release = () => {}
  let reach: AddressedTyping["reach"] | undefined, preview: string | undefined
  // Before an answer the first copy can take focus. Once the address is known, use the same
  // destination check as typing, even when the copy arrives before its video.
  const focus: AddressFocus = document => !cancelled && (ended
    ? document === preview
    : !reach || reach(document) === "arrived")
  opening.set(browser, focus)
  const end = () => {
    if (ended) return
    if (opening.get(browser) === focus) opening.delete(browser)
    ended = true; clearTimeout(timer); view.removeEventListener("keydown", onKey, true); release()
    if (waiting.delete(browser)) browser.dispatchEvent(new view.Event(addressTypingEnded))
  }
  const timer = setTimeout(() => end(), MAX_AGE_MS)
  const onKey = (event: KeyboardEvent) => {
    if (event.target !== browser || event.ctrlKey || event.metaKey || event.altKey || event.isComposing || event.key === "Tab") return
    // Escape gives up the page, and with it what was typed for it.
    if (event.key === "Escape") { cancelled = true; typed.length = 0; waiting.delete(browser); return }
    // Shift stays with a key where it changes what the key does: Shift+Enter breaks a line, Shift+ArrowLeft extends a selection.
    const action = browserKeyInput(event.key, event.shiftKey && event.key.length > 1 ? 8 : 0)
    if (!action) return
    // The copy still on screen also keeps what is typed on the window, for its own page: this key is not for that one.
    event.preventDefault(); event.stopPropagation()
    if (typed.length < MAX_KEYS) typed.push(action)
    waiting.add(browser)
  }
  view.addEventListener("keydown", onKey, true)
  void opened.then(page => {
    if (ended) return
    if (!page) { end(); return }
    const tab = shownPageOfTab(page.tab_id), before = tab.document_id
    const addressed: AddressedTyping = {
      typed,
      reach: shown => {
        if (isBlankPage(shown) && (shown !== page.document_id || siteOf(page.url))) return "waits"
        if (shown === page.document_id) return "arrived"
        if (shown === page.left) return "waits"
        const itsSite = isPageOfSite(shown, page.url)
        if (page.document_id) return shown === before ? "waits" : itsSite || staysOnSite(page.document_id, shown) ? "arrived" : "other_page"
        // A new tab without an address yet: the first page it shows is the one.
        if (!page.url) return "arrived"
        return itsSite ? "arrived" : shown === before ? "waits" : "other_page"
      },
      // A video preview can finish the address before its own copy is ready.
      end: () => {
        const shown = tab.document_id
        if (shown && focus(shown)) preview = shown
        end()
      },
    }
    reach = addressed.reach
    tab.addressed = addressed
    release = () => { if (tab.addressed === addressed) tab.addressed = undefined }
    tab.showing?.()
  }, end)
  return () => { cancelled = true; end() }
}

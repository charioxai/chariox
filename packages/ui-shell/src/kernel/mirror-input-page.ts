// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { pageRuntimeState } from '@chariox/kernel-transport/page-runtime-state'
import type { HeldInput, TypingAction } from './mirror-typing-hold.js'

/** Typing and clicks stay with the page they were made for. Input that had to wait names the document it was made in; before it
 * goes out, that document is compared with the one that would receive it. */
const PAGES = 256, WAITING_MS = 60_000
/** Site of each document a mirror showed (document ids are Chrome's own and never repeat); null: a page without a site of its own. */
const sites = pageRuntimeState('browser-page-sites', () => new Map<string, string | null>())
const urls = pageRuntimeState('browser-page-urls', () => new Map<string, string | null>())
const shown = new WeakMap<HTMLIFrameElement, string>()

/** The site of an address; null: it has none of its own, such as a blank page. */
export function siteOf(url: string | undefined): string | null {
  try { const { origin } = new URL(url!); return origin === 'null' ? null : origin } catch { return null }
}

/** Normalized page address (origin + pathname + search, without fragment); null for blank/opaque pages. */
export function pageUrlOf(url: string | undefined): string | null {
  try {
    const parsed = new URL(url!)
    return parsed.origin === 'null' ? null : `${parsed.origin}${parsed.pathname}${parsed.search}`
  } catch {
    return null
  }
}

export function notePageSite(document_id: string, url: string | undefined): void {
  sites.delete(document_id); sites.set(document_id, siteOf(url))
  if (sites.size > PAGES) sites.delete(sites.keys().next().value!)
  urls.delete(document_id); urls.set(document_id, pageUrlOf(url))
  if (urls.size > PAGES) urls.delete(urls.keys().next().value!)
}
/** The document a frame shows. A held previous page keeps its own frame, so it keeps its document too. */
export function notePageFrame(frame: HTMLIFrameElement, document_id: string): void { shown.set(frame, document_id) }
export const pageOfFrame = (frame: HTMLIFrameElement | undefined): string | undefined => frame && shown.get(frame)

/** A page that is known to have no address of its own, such as the blank one a new tab starts with. */
export const isBlankPage = (document_id: string): boolean => sites.get(document_id) === null

/** Whether a document belongs to the site of this address. */
export const isPageOfSite = (document_id: string, url: string | undefined): boolean => { const site = siteOf(url); return !!site && site === sites.get(document_id) }

/** True when input made for document `from` may go to document `to`: the same document, or another page of the same known site. */
export function staysOnSite(from: string | undefined, to: string | undefined): boolean {
  if (!from || !to) return false
  if (from === to) return true
  const site = sites.get(from)
  return !!site && site === sites.get(to)
}

/** Row 1840: true when `from` and `to` are the same document or reloads/re-opens of the exact same page URL. */
export function samePageUrl(from: string | undefined, to: string | undefined): boolean {
  if (!from || !to) return false
  if (from === to) return true
  const url = urls.get(from)
  return !!url && url === urls.get(to)
}

/** What was typed after an address, until the tab shows the page that address opened. */
export interface AddressedTyping {
  readonly typed: Exclude<TypingAction, { kind: 'selection' }>[]
  /** Whether the document the tab shows now is that page, still the one before it, or another one that took its place. */
  reach(shown: string): 'arrived' | 'waits' | 'other_page'
  end(): void
}

/** The page a tab last had on screen. It outlives the view, which starts anew for the same tab after a reconnect, a retry or a return to it. */
export interface ShownPage {
  document_id?: string
  addressed?: AddressedTyping
  /** The tab's view looks again whether what was typed after an address can go to the page on screen. */
  showing?: () => void
  /** Input that still waited for the kernel when a view of the tab ended, until another view takes it. */
  waiting?: HeldInput[]
  /** The tab's newest view takes what waits. It starts before the view it replaces ends: that one stays on screen until the new one paints. */
  adopting?: () => void
}
/** A view of the tab ended with this input still waiting. The tab's other view takes it now, or else its next one does. */
export function handOverWaiting(page: ShownPage, waiting: HeldInput[]): void {
  if (!waiting.length) return
  const kept = page.waiting = [...page.waiting ?? [], ...waiting]
  page.adopting?.()
  // No other view came: what was typed is not kept longer than a view keeps it.
  if (page.waiting !== kept) return
  const drop = setTimeout(() => { if (page.waiting === kept) page.waiting = undefined }, WAITING_MS) as ReturnType<typeof setTimeout> & { unref?(): void }
  drop.unref?.()
}
const tabs = pageRuntimeState('browser-shown-pages', () => new Map<string, ShownPage>())
export function shownPageOfTab(tab_id: string): ShownPage {
  const page = tabs.get(tab_id) ?? {}
  tabs.delete(tab_id); tabs.set(tab_id, page)
  if (tabs.size > PAGES) tabs.delete(tabs.keys().next().value!)
  return page
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { pageRuntimeState } from '@chariox/kernel-transport/page-runtime-state'

/** Typing and clicks stay with the page they were made for. Input that had to wait names the document it was made in; before it
 * goes out, that document is compared with the one that would receive it. */
const PAGES = 256
/** Site of each document a mirror showed (document ids are Chrome's own and never repeat); null: a page without a site of its own. */
const sites = pageRuntimeState('browser-page-sites', () => new Map<string, string | null>())
const shown = new WeakMap<HTMLIFrameElement, string>()

function siteOf(url: string | undefined): string | null {
  try { const { origin } = new URL(url!); return origin === 'null' ? null : origin } catch { return null }
}

export function notePageSite(document_id: string, url: string | undefined): void {
  sites.delete(document_id); sites.set(document_id, siteOf(url))
  if (sites.size > PAGES) sites.delete(sites.keys().next().value!)
}
/** The document a frame shows. A held previous page keeps its own frame, so it keeps its document too. */
export function notePageFrame(frame: HTMLIFrameElement, document_id: string): void { shown.set(frame, document_id) }
export const pageOfFrame = (frame: HTMLIFrameElement | undefined): string | undefined => frame && shown.get(frame)

/** True when input made for document `from` may go to document `to`: the same document, or another page of the same known site. */
export function staysOnSite(from: string | undefined, to: string | undefined): boolean {
  if (!from || !to) return false
  if (from === to) return true
  const site = sites.get(from)
  return !!site && site === sites.get(to)
}

/** The page a tab last had on screen. It outlives the view, which starts anew for the same tab after a reconnect, a retry or a return to it. */
export interface ShownPage { document_id?: string }
const tabs = pageRuntimeState('browser-shown-pages', () => new Map<string, ShownPage>())
export function shownPageOfTab(tab_id: string): ShownPage {
  const page = tabs.get(tab_id) ?? {}
  tabs.delete(tab_id); tabs.set(tab_id, page)
  if (tabs.size > PAGES) tabs.delete(tabs.keys().next().value!)
  return page
}

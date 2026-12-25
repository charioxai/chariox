// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useRef, useState } from "react"
import type { BrowserPaintMode } from "./page-runtime.js"

/** (BROWSER-UX-09): an Enter in the Chrome band starts a navigation the viewer cannot see yet. Chrome's own
 * pixels show from the keypress until the Tab's new document paints: its surface reported a mode (mirror or video) after
 * the Tab's document id changed, or its mode left and re-entered mirror. The fallback bounds a keypress that navigated nothing. */
export const BAND_NAVIGATION_FALLBACK_MS = 8000
/** The same bound while the kernel has not answered a navigation, or answered that its server has not. */
export const SLOW_NAVIGATION_MS = 60_000
/** A new URL on the same document (a fragment jump) is its own destination: Chrome's pixels are already the page. The wait
 * lets a cross-document navigation's document id arrive after its URL. */
export const BAND_SAME_DOCUMENT_MS = 400
/** How long after a mirror link press its Tab's commit still counts as that press's navigation. */
export const LINK_PRESS_MS = 3000

/** Escape or a Chrome omnibox/tab shortcut (Ctrl/Alt/Meta + L/D/T/W) cancels a pending band navigation. */
export function isBandNavigationCancelKey(input: { kind: string; key?: string; modifiers?: number }): boolean {
  return input.kind === "key" && (input.key === "Escape" || ((input.modifiers ?? 0) & 7) !== 0 && /^(?:l|d|t|w)$/i.test(input.key ?? ""))
}

export function useBandNavigation(paintMode: BrowserPaintMode | null, documentId?: string, modeReports = 0, url?: string) {
  const [navigating, setNavigating] = useState(false), left = useRef(false)
  // Counts the navigations started here, so a preview can tell its own navigation from a later one. The ref is read by
  // callbacks that may run before the next render.
  const [started, setStarted] = useState(0), starts = useRef(0)
  const [waiting, setWaiting] = useState(0)
  const latest = useRef({ documentId, url }), submitted = useRef<{ documentId?: string; url?: string; changedAt: number | null }>({ changedAt: null })
  latest.current = { documentId, url }
  const land = useCallback(() => setNavigating(false), [])
  const cancel = useCallback((at?: number) => {
    if (at === undefined || starts.current === at) setNavigating(false)
  }, [])
  /** A navigation away from `documentId` (default: the current one) started. */
  const begin = useCallback((documentId?: string) => {
    left.current = false; submitted.current = { documentId: documentId ?? latest.current.documentId, url: latest.current.url, changedAt: null }; setNavigating(true)
    const next = ++starts.current; setStarted(next); return next
  }, [])
  /** Navigation `at` is known to be loading until `stopWaiting`: Chrome names its address before it leaves the old document, so
   * a new URL there is no landing. */
  const keepWaiting = useCallback((at: number) => { if (starts.current === at) setWaiting(at) }, [])
  const stopWaiting = useCallback((at: number) => setWaiting(latest => latest === at ? 0 : latest), [])
  const onInput = useCallback((input: { kind: string; key?: string; modifiers?: number }) => {
    if (input.kind === "key" && input.key === "Enter") begin()
    else if (isBandNavigationCancelKey(input)) land()
  }, [begin, land])
  useEffect(() => {
    if (!navigating) return
    const timer = setTimeout(() => setNavigating(false), waiting === started ? SLOW_NAVIGATION_MS : BAND_NAVIGATION_FALLBACK_MS)
    return () => clearTimeout(timer)
  }, [navigating, started, waiting])
  useEffect(() => {
    if (!navigating) return
    if (paintMode !== "mirror") left.current = true
    else if (left.current) { land(); return }
    // The new document is known (its id changed) and its surface has reported a live mode since.
    const sent = submitted.current
    if (documentId !== undefined && documentId !== sent.documentId && sent.changedAt === null) sent.changedAt = modeReports
    if (sent.changedAt !== null && modeReports > sent.changedAt && (paintMode === "mirror" || paintMode === "video")) land()
  }, [navigating, started, paintMode, documentId, modeReports, land])
  useEffect(() => {
    if (!navigating || waiting === started || url === undefined || url === submitted.current.url || documentId !== submitted.current.documentId) return
    const timer = setTimeout(() => setNavigating(false), BAND_SAME_DOCUMENT_MS)
    return () => clearTimeout(timer)
  }, [navigating, started, waiting, url, documentId])
  return { navigating, started, starts, onInput, begin, cancel, keepWaiting, stopWaiting }
}

/** a link pressed in the mirror is a navigation the viewer cannot see yet, like an Enter in the band. A press
 * that navigates nothing leaves the mirror as it is; the document the Tab then commits starts the navigation. */
export function useLinkNavigation(paintMode: BrowserPaintMode | null, documentId?: string, modeReports = 0, url?: string) {
  const navigation = useBandNavigation(paintMode, documentId, modeReports, url)
  const pressed = useRef<{ documentId?: string; at: number } | null>(null), current = useRef(documentId)
  current.current = documentId
  const { begin } = navigation
  const onNavigation = useCallback((phase: "link" | "committed") => {
    if (phase === "link") { pressed.current = { documentId: current.current, at: performance.now() }; return }
    const press = pressed.current; pressed.current = null
    if (press && performance.now() - press.at <= LINK_PRESS_MS) begin(press.documentId)
  }, [begin])
  return { navigating: navigation.navigating, started: navigation.started, starts: navigation.starts, onNavigation }
}

/** Whether Chrome's window display should stream: while a Tab opens or another Tab is being shown (no surface of its own
 * yet), and under a page the mirror does not paint. A Tab's own navigation never needs it: the Tab's page display lives
 * across its documents (protocol 720) and shows the new document from its commit, so a navigation encodes its pixels once.
 * The new document's preview suspends it at once. */
export function windowLayerDemand({ changing, paintMode, previewing }: { changing: boolean; paintMode: BrowserPaintMode | null; previewing: boolean }): { wanted: boolean; immediate: boolean } {
  return { wanted: !previewing && (changing || paintMode !== "mirror"), immediate: previewing }
}

/** A navigation's native preview, bound to the Tab view (`tab:generation:attachment`), the document it shows and the
 * navigation that document committed in: another Tab, or a navigation started after that commit, has no preview yet. */
export type NavigationPreview = { view: string; document: string; navigation: number }
/** The Tab committed `document` (its preview starts attaching) while `navigation` was the latest. The preview belongs to that
 * navigation however late its first frame arrives; a repeated commit of the same document keeps its first navigation. */
export function bindPreview(bound: NavigationPreview | null, view: string, document: string, navigation: number): NavigationPreview {
  return bound?.view === view && bound.document === document ? bound : { view, document, navigation }
}
/** The preview a frame of `document` shows: its commit's binding. A document that is not the Tab's latest commit has none. */
export function reportPreview(bound: NavigationPreview | null, view: string, document: string | null): NavigationPreview | null {
  return document !== null && bound?.view === view && bound.document === document ? bound : null
}
export function previewShowing(preview: NavigationPreview | null, view: string | null, navigation: number): boolean {
  return !!preview && preview.view === view && preview.navigation === navigation
}

/** Chrome closes its omnibox list at the Enter that starts a band navigation, but the window state saying so
 * arrives a round trip later, and a popup stream's first frame can land after the Enter (a closed list painted over the old
 * page for 100-200 ms). The list reported before the Enter is not drawn; the next window state decides again. */
export function useOpenPopups<P>(popups: P[] | undefined, started: number): P[] | undefined {
  const [atEnter, setAtEnter] = useState<{ started: number; popups: P[] | undefined }>({ started, popups: undefined })
  const before = atEnter.started === started ? atEnter.popups : popups
  if (atEnter.started !== started) setAtEnter({ started, popups })
  return started && popups !== undefined && popups === before ? undefined : popups
}

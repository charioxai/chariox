// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1264: single source of truth for Room Browser audio playing across desks, windows, Dock, and System bar.
import { useSyncExternalStore } from "react"

import type { KernelId } from "@chariox/terminal-domain"
import { deskName, roomLayoutOf, tabsForFrame, type ShellState, type WindowFrame, type WindowTab } from "@chariox/terminal-os-model"

import type { KernelBrowserController, Tab } from "../kernel-browser/controller.js"
import { featureId } from "./programs/open-program.js"
import { windowTitle } from "./window-title.js"

/** The park and audio key of a machine's main Browser: it shows the person's own Tabs and belongs to no Room. */
export const PERSON_BROWSER_KEY = "owner:person"

export type AudibleBrowserTab = {
  readonly key: string
  readonly kernelId: KernelId
  /** The Room whose Browser plays this tab; null for the person's own Browser. */
  readonly roomId: string | null
  readonly tabId: string
  readonly title: string
  readonly url: string
  readonly muted: boolean
  readonly mute: () => Promise<void>
  readonly selectTab: () => void
}

export type LocatedAudibleSource = {
  readonly entry: AudibleBrowserTab
  readonly deskId: string | null
  readonly deskLabel: string
  readonly hiddenDesk: boolean
  readonly windowId: string | null
  readonly windowTitle: string | null
  readonly windowTabId: string | null
  readonly windowMinimized: boolean
}

type RegisteredBrowser = {
  readonly kernelId: KernelId
  readonly roomId: string | null
  readonly controller: KernelBrowserController
  readonly unsubscribe: () => void
  refs: number
}

const registered = new Map<string, RegisteredBrowser>()
const listeners = new Set<() => void>()
let cachedSnapshot: readonly AudibleBrowserTab[] = []

function regKey(kernelId: KernelId, scope: string): string {
  return `${kernelId}\0${scope}`
}

function tabDisplayTitle(tab: Tab): string {
  const title = tab.title.trim()
  if (title) return title
  try {
    const parsed = new URL(tab.url)
    if (parsed.hostname) return parsed.hostname.replace(/^www\./, "")
  } catch {
    // Non-URL fallback below.
  }
  return "Browser tab"
}

function recomputeSnapshot(): void {
  const next: AudibleBrowserTab[] = []
  for (const { kernelId, roomId, controller } of registered.values()) {
    for (const tab of controller.audibleTabs) {
      const tabId = tab.tab_id
      next.push({
        key: `${kernelId}\0${roomId ?? PERSON_BROWSER_KEY}\0${tabId}`,
        kernelId,
        roomId,
        tabId,
        title: tabDisplayTitle(tab),
        url: tab.url,
        muted: Boolean(tab.muted),
        mute: () => controller.setMuted(true, tabId),
        selectTab: () => {
          controller.selectTab(tabId)
          controller.claimTab(tabId, true)
        },
      })
    }
  }
  if (
    next.length === cachedSnapshot.length &&
    next.every((item, index) => {
      const prev = cachedSnapshot[index]
      return prev !== undefined && prev.key === item.key && prev.title === item.title && prev.url === item.url && prev.muted === item.muted
    })
  ) {
    return
  }
  cachedSnapshot = next
  for (const listener of listeners) listener()
}

/** Tracks audible tabs for one Browser controller across desk switches and parked remounts (ref-counted per controller). `scope` is the Room id, or PERSON_BROWSER_KEY for the person's own Browser. */
export function registerRoomBrowserAudio(kernelId: KernelId, scope: string, controller: KernelBrowserController): () => void {
  const key = regKey(kernelId, scope)
  const roomId = scope === PERSON_BROWSER_KEY ? null : scope
  const existing = registered.get(key)
  let record: RegisteredBrowser
  if (existing && existing.controller === controller) {
    existing.refs += 1
    record = existing
  } else {
    existing?.unsubscribe()
    const unsubscribe = controller.subscribe(recomputeSnapshot)
    record = { kernelId, roomId, controller, unsubscribe, refs: 1 }
    registered.set(key, record)
  }
  recomputeSnapshot()
  let released = false
  return () => {
    if (released) return
    released = true
    const current = registered.get(key)
    if (current !== record) return
    current.refs -= 1
    if (current.refs <= 0) {
      registered.delete(key)
      current.unsubscribe()
      recomputeSnapshot()
    }
  }
}

export function subscribeBrowserAudio(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

export function getAudibleBrowserTabsSnapshot(): readonly AudibleBrowserTab[] {
  return cachedSnapshot
}

export function useAudibleBrowserTabs(): readonly AudibleBrowserTab[] {
  return useSyncExternalStore(subscribeBrowserAudio, getAudibleBrowserTabsSnapshot, getAudibleBrowserTabsSnapshot)
}

function isBrowserProgramTab(tab: WindowTab): boolean {
  return featureId(tab) === "browser" || tab.kind === "browser"
}

function findWindowForEntry(
  state: ShellState,
  entry: AudibleBrowserTab,
): { readonly deskId: string; readonly deskLabel: string; readonly frame: WindowFrame; readonly tab: WindowTab } | null {
  type Match = { readonly deskId: string; readonly deskLabel: string; readonly frame: WindowFrame; readonly tab: WindowTab }
  let browserMatch: Match | null = null
  let unscopedBrowserMatch: Match | null = null
  let roomFallback: Match | null = null
  for (const desk of state.desks) {
    const label = deskName(state, desk)
    for (const frame of desk.windows) {
      for (const tab of tabsForFrame(frame)) {
        if (tab.kind === "room" && tab.kernel === entry.kernelId && tab.roomId === entry.roomId) {
          const match = { deskId: desk.id, deskLabel: label, frame, tab }
          if (roomLayoutOf(tab).groups.some(group => group.ids.includes("browser"))) return match
          if (!roomFallback) roomFallback = match
        } else if (isBrowserProgramTab(tab)) {
          const match = { deskId: desk.id, deskLabel: label, frame, tab }
          if (tab.kernel === entry.kernelId && !browserMatch) browserMatch = match
          else if (typeof tab.kernel !== "string" && !unscopedBrowserMatch) unscopedBrowserMatch = match
        }
      }
    }
  }
  return browserMatch ?? unscopedBrowserMatch ?? roomFallback
}

const EMPTY_AUDIBLE_SOURCES: readonly LocatedAudibleSource[] = []

/** Maps every audible browser tab to its Desk, Window, and WindowTab in `state`. */
export function locateAudibleSources(
  entries: readonly AudibleBrowserTab[],
  state: ShellState | null,
): readonly LocatedAudibleSource[] {
  if (!entries.length) return EMPTY_AUDIBLE_SOURCES
  return entries.map(entry => {
    const match = state ? findWindowForEntry(state, entry) : null
    if (!match || !state) {
      return {
        entry,
        deskId: null,
        deskLabel: "Browser",
        hiddenDesk: false,
        windowId: null,
        windowTitle: null,
        windowTabId: null,
        windowMinimized: false,
      }
    }
    return {
      entry,
      deskId: match.deskId,
      deskLabel: match.deskLabel,
      hiddenDesk: match.deskId !== state.activeDeskId,
      windowId: match.frame.id,
      windowTitle: windowTitle(match.frame),
      windowTabId: match.tab.id,
      windowMinimized: Boolean(match.frame.minimized),
    }
  })
}

export async function muteAudibleSources(sources: readonly LocatedAudibleSource[]): Promise<void> {
  await Promise.allSettled(sources.map(source => source.entry.mute()))
}

export function resetBrowserAudioForTests(): void {
  for (const entry of registered.values()) entry.unsubscribe()
  registered.clear()
  cachedSnapshot = []
  listeners.clear()
}

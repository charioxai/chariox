// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useState, useSyncExternalStore } from "react"
import { clientStorageChoiceKey, type ClientStorage } from "@chariox/terminal-domain"

export interface FloatingPoint { readonly x: number; readonly y: number }
export interface FloatingRect { readonly left: number; readonly top: number; readonly width: number; readonly height: number }
export interface FloatingPromptPlacement {
  readonly left: number
  readonly verticalAnchor: "top" | "bottom"
  readonly top: number | null
  readonly bottom: number | null
  readonly maxWidth: number
  readonly maxHeight: number
  readonly topInset: number
}

export type FloatingPromptRuntimeModule = typeof import("./floating-prompt-runtime.js")
export type FloatingPromptChunkStatus = "idle" | "loading" | "ready" | "failed"
export interface FloatingPromptChunkSnapshot { readonly status: FloatingPromptChunkStatus; readonly module: FloatingPromptRuntimeModule | null }

const defaultImport = (): Promise<FloatingPromptRuntimeModule> => import("./floating-prompt-runtime.js")
let loader = defaultImport
let snap: FloatingPromptChunkSnapshot = { status: "idle", module: null }
let inflight: Promise<FloatingPromptRuntimeModule | null> | null = null
let gen = 0
const subs = new Set<() => void>()
const emit = (next: FloatingPromptChunkSnapshot) => { snap = next; for (const fn of [...subs]) { try { fn() } catch { /* isolate */ } } }
const sub = (fn: () => void) => { subs.add(fn); return () => { subs.delete(fn) } }

export const getFloatingPromptChunkSnapshot = (): FloatingPromptChunkSnapshot => snap

/** Loads the desktop floating-prompt chunk quietly: failures fall back to the docked prompt with no notice or status line. */
export function loadFloatingPromptRuntime(): Promise<FloatingPromptRuntimeModule | null> {
  if (snap.status === "ready") return Promise.resolve(snap.module)
  if (inflight) return inflight
  const id = ++gen
  emit({ status: "loading", module: null })
  return (inflight = Promise.resolve().then(() => loader()).then(
    module => (id !== gen ? null : (inflight = null, emit({ status: "ready", module }), module)),
    () => (id !== gen ? null : (inflight = null, emit({ status: "failed", module: null }), null)),
  ))
}

export const FLOATING_PROMPT_HIDE_WAIT_MS = 4_000

/** Waits up to `timeoutMs` for the floating-prompt chunk to load; returns false on failure or timeout so callers never hang or misreport hidden state. */
export async function waitForFloatingPromptReady(timeoutMs = FLOATING_PROMPT_HIDE_WAIT_MS): Promise<boolean> {
  if (snap.status === "ready") return true
  if (snap.status === "failed") return false
  let timer: ReturnType<typeof setTimeout> | undefined
  try {
    return await Promise.race([
      loadFloatingPromptRuntime().then(mod => mod !== null),
      new Promise<boolean>(resolve => { timer = setTimeout(() => resolve(false), timeoutMs) }),
    ])
  } finally {
    if (timer !== undefined) clearTimeout(timer)
  }
}

export const useFloatingPromptChunk = (): FloatingPromptChunkSnapshot => useSyncExternalStore(sub, getFloatingPromptChunkSnapshot, getFloatingPromptChunkSnapshot)

export function resetFloatingPromptRuntimeForTests(next?: () => Promise<FloatingPromptRuntimeModule>): void {
  gen += 1
  inflight = null
  loader = next ?? defaultImport
  emit({ status: "idle", module: null })
}

export const desktopPromptVisibilityKey = (principal: string) => clientStorageChoiceKey(`chariox.os.v1.desktop-prompt.${principal}`, ["shown", "hidden"])

export function useDesktopPromptHidden(storage: ClientStorage, principal: string | null) {
  const read = useCallback(() => (principal ? storage.read(desktopPromptVisibilityKey(principal)) === "hidden" : false), [storage, principal])
  const [entry, setEntry] = useState(() => ({ principal, hidden: read() }))
  const hidden = entry.principal === principal ? entry.hidden : read()
  useEffect(() => { setEntry({ principal, hidden: read() }) }, [principal, read])
  const setHidden = useCallback((next: boolean) => { setEntry({ principal, hidden: next }); if (principal) storage.write(desktopPromptVisibilityKey(principal), next ? "hidden" : "shown") }, [principal, storage])
  const toggleHidden = useCallback(() => {
    setEntry(prev => {
      const current = prev.principal === principal ? prev.hidden : read()
      const next = !current
      if (principal) storage.write(desktopPromptVisibilityKey(principal), next ? "hidden" : "shown")
      return { principal, hidden: next }
    })
  }, [principal, storage, read])
  return { hidden, setHidden, toggleHidden }
}

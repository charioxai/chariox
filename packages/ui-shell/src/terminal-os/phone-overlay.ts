// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useRef } from "react"

type Dismiss = () => void

interface HostOverlayState {
  count: number
  readonly dismissers: Set<Dismiss>
}

const hostStates = new WeakMap<HTMLElement, HostOverlayState>()

function stateFor(host: HTMLElement): HostOverlayState {
  let state = hostStates.get(host)
  if (!state) {
    state = { count: 0, dismissers: new Set() }
    hostStates.set(host, state)
  }
  return state
}

/** Marks `host` with `data-phone-overlay="true"` while held and registers an optional dismiss callback for home swipe. */
export function acquirePhoneOverlay(host: HTMLElement, dismiss?: Dismiss): () => void {
  const state = stateFor(host)
  state.count += 1
  if (state.count === 1) host.dataset.phoneOverlay = "true"
  if (dismiss) state.dismissers.add(dismiss)
  let released = false
  return () => {
    if (released) return
    released = true
    if (dismiss) state.dismissers.delete(dismiss)
    state.count = Math.max(0, state.count - 1)
    if (state.count === 0) {
      delete host.dataset.phoneOverlay
      if (state.dismissers.size === 0) hostStates.delete(host)
    }
  }
}

/** Dismisses every currently open dismissible phone overlay/sheet on `host` (topmost first). */
export function dismissPhoneOverlays(host: HTMLElement | null | undefined): void {
  if (!host) return
  const state = hostStates.get(host)
  if (!state || state.dismissers.size === 0) return
  for (const dismiss of [...state.dismissers].reverse()) dismiss()
}

/** Keeps `data-phone-overlay="true"` on the enclosing `.terminal-os` host while `active`, and registers `onDismiss` for home swipe. */
export function usePhoneOverlay(
  resolveHost: () => HTMLElement | null | undefined,
  active: boolean,
  onDismiss?: Dismiss,
): void {
  const resolveRef = useRef(resolveHost)
  resolveRef.current = resolveHost
  const dismissRef = useRef(onDismiss)
  dismissRef.current = onDismiss
  const hasDismiss = Boolean(onDismiss)
  useLayoutEffect(() => {
    if (!active) return
    const target = resolveRef.current()
    const host = target?.closest<HTMLElement>(".terminal-os") ?? (target?.matches?.(".terminal-os") ? target : null)
    if (!host) return
    const callback: Dismiss | undefined = hasDismiss ? () => { dismissRef.current?.() } : undefined
    return acquirePhoneOverlay(host, callback)
  }, [active, hasDismiss])
}

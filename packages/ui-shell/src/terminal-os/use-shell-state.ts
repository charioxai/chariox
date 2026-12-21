// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Web terminal's arrangement for the signed-in person: loaded from client
// storage under their principal, and saved after every change they make.
import { useCallback, useEffect, useMemo, useRef, useState } from "react"

import type { ClientStorage, Identity } from "@chariox/terminal-domain"
import { loadShellState, saveShellState, type ShellPrincipal, type ShellState } from "@chariox/terminal-os-model"
import { reportUiError } from "./ui-error.js"

export type ShellSession =
  /** `preview`: the Desks saved under this browser's last principal, drawn read-only until the session confirms it. */
  | { readonly status: "loading"; readonly preview: ShellState | null }
  | { readonly status: "failed"; readonly retry: () => void }
  | {
      readonly status: "ready"
      readonly principal: ShellPrincipal
      readonly state: ShellState
      readonly restoredFromStorage?: boolean
      readonly change: (update: (state: ShellState) => ShellState) => void
    }

type Loaded = { readonly principal: ShellPrincipal; readonly state: ShellState; readonly restoredFromStorage: boolean; readonly edits: number }

export function useShellState(identity: Pick<Identity, "principal" | "lastPrincipal">, storage: ClientStorage, remember = true): ShellSession {
  const [loaded, setLoaded] = useState<Loaded | { readonly failure: true } | null>(null)
  const [attempt, setAttempt] = useState(0)
  const retry = useCallback(() => { setLoaded(null); setAttempt(value => value + 1) }, [])
  const principalRef = useRef<ShellPrincipal | null>(null)

  useEffect(() => {
    let current = true
    identity.principal().then(
      principal => {
        if (!current) return
        const restore = loadShellState(storage, principal)
        principalRef.current = principal
        if (restore.kind === "unreadable") reportUiError("shell-state.restore", restore.reason)
        if (restore.kind === "foreign") reportUiError("shell-state.restore", "The saved Desks belong to another person")
        setLoaded({ principal, state: restore.state, restoredFromStorage: restore.kind === "restored", edits: 0 })
      },
      (error: unknown) => {
        if (!current) return
        reportUiError("shell-state.load", error)
        setLoaded({ failure: true })
      },
    )
    return () => { current = false }
  }, [identity, storage, attempt])

  // A failed read is retried quietly; the person keeps the empty Desktop.
  const failed = loaded !== null && "failure" in loaded
  useEffect(() => {
    if (!failed) return
    const timer = setTimeout(retry, 5000)
    return () => clearTimeout(timer)
  }, [failed, retry])

  // Pop-outs return their edits to the originating tab, which saves the full Desk seed.
  // Loading never rewrites storage; the first change does.
  const edits = loaded && "edits" in loaded ? loaded.edits : 0
  const state = loaded && "state" in loaded ? loaded.state : null
  useEffect(() => {
    const principal = principalRef.current
    if (!remember || edits === 0 || state === null || principal === null) return
    const saved = saveShellState(storage, principal, state)
    if (!saved.saved) reportUiError("shell-state.save", saved.reason)
  }, [edits, state, storage, remember])

  const change = useCallback((update: (state: ShellState) => ShellState) => {
    // An update that returns the state it was given changed nothing: nothing re-renders and nothing is saved.
    setLoaded(previous => { if (!previous || !("state" in previous)) return previous; const next = update(previous.state); return next === previous.state ? previous : { ...previous, state: next, edits: previous.edits + 1 } })
  }, [])

  const preview = useMemo(() => {
    const principal = identity.lastPrincipal()
    const restore = principal === null ? null : loadShellState(storage, principal)
    return restore?.kind === "restored" ? restore.state : null
  }, [identity, storage])
  return useMemo<ShellSession>(() => {
    if (loaded === null) return { status: "loading", preview }
    if ("failure" in loaded) return { status: "failed", retry }
    return { status: "ready", principal: loaded.principal, state: loaded.state, restoredFromStorage: loaded.restoredFromStorage, change }
  }, [loaded, preview, retry, change])
}

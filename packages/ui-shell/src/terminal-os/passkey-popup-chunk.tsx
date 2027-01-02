// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useCallback, useEffect, useMemo, useState, useSyncExternalStore } from "react"
import { createStore, type PasskeyPopupState } from "@chariox/terminal-domain"
import { ChunkLoadFailed } from "./chunk-load-failed.js"
import { withWindowDecoders } from "./data/window-decoders.js"
import { deferredChunk, useDeferredChunk } from "./deferred-chunk.js"
import { DeferredOverlay as Overlay } from "./deferred-overlay.js"
import { useCardOnScreen } from "./passkey-card-on-screen.js"
import { usePasskeyHub } from "./passkey-context.js"

const popup = deferredChunk("passkey-popup", () => import("./passkey-popup.js"), withWindowDecoders)
export const loadPasskeyPopup = popup.load
const noInstallFailures = createStore<readonly never[]>([])
const emptyPasskeyState: PasskeyPopupState = { entries: [], focus: null }
const noopSubscribe = () => () => {}
const getEmptyPasskeyState = () => emptyPasskeyState

/** Subscribes to passkey state inside the popup leaf so the root shell avoids re-rendering on countdown ticks or reconnect listings. */
export const ShellPasskeyPopup = memo(function ShellPasskeyPopup({ machineName }: { readonly machineName?: (kernelId: string) => string | undefined }) {
  const hub = usePasskeyHub()
  const store = hub?.state
  const state = useSyncExternalStore(
    store ? store.subscribe : noopSubscribe,
    store ? store.get : getEmptyPasskeyState,
  )
  return <ChunkedPasskeyPopup state={state} machineName={machineName} />
})

/** Subscribes only to the sorted set of waiting `${origin}\n${sessionId}` keys, ignoring countdown ticks and listed churn. */
export function useWaitingAssistantSessions(): ReadonlySet<string> {
  const hub = usePasskeyHub()
  const store = hub?.state
  const signature = useSyncExternalStore(
    store ? store.subscribe : noopSubscribe,
    () => {
      const entries = store ? store.get().entries : emptyPasskeyState.entries
      if (entries.length === 0) return ""
      const keys = new Set<string>()
      for (const entry of entries) {
        if (entry.origin && entry.prompt.sessionId) keys.add(`${entry.origin}\n${entry.prompt.sessionId}`)
      }
      if (keys.size === 0) return ""
      return JSON.stringify([...keys].sort())
    },
  )
  return useMemo(() => new Set(signature ? (JSON.parse(signature) as string[]) : []), [signature])
}

/** The passkey popup, its code loaded with the first prompt or failed install it shows: most pages never show one. */
export const ChunkedPasskeyPopup = memo(function ChunkedPasskeyPopup({ state: all, machineName }: { readonly state: PasskeyPopupState; readonly machineName?: (kernelId: string) => string | undefined }) {
  // What waits in the Inbox opens no window by itself.
  const state = useMemo(() => all.entries.some(entry => entry.inInbox === "waiting") ? { ...all, entries: all.entries.filter(entry => entry.inInbox !== "waiting") } : all, [all])
  const hub = usePasskeyHub()
  const store = hub?.installFailures ?? noInstallFailures
  const getFailureCount = useCallback(() => store.get().length, [store])
  const installFailureCount = useSyncExternalStore(store.subscribe, getFailureCount)
  if (state.entries.length === 0 && installFailureCount === 0) return null
  // Review on a waiting approval asks again (`focus`), so it brings back a closed failure.
  const asking = [...state.entries.map(entry => entry.key), installFailureCount, state.focus?.nonce ?? 0].join(" ")
  // An App install waits for its owner and has no stripe to reopen it, so its failure stays until the reload, as the install popup does.
  const install = installFailureCount > 0 || state.entries.some(entry => entry.prompt.kind === "app_install" && !entry.inInbox)
  return <LoadedPasskeyPopup state={state} asking={asking} install={install} machineName={machineName} />
})

/** Shows nothing; names the request whose card opens as soon as its code is here. */
function CardOpening({ state: { entries, focus } }: { readonly state: PasskeyPopupState }) {
  useCardOnScreen(entries.find(entry => entry.key === focus?.key) ?? entries[0], entries, false)
  return null
}

/**
 * `asking`: what the popup asks now. A popup whose code failed to load says so with a reload, since a run waits on its answer and the
 * kernel keeps the question; closing that hides it until something new is asked or Review asks again, which asks for the code again.
 */
const LoadedPasskeyPopup = memo(function LoadedPasskeyPopup({ state, asking, install, machineName }: { readonly state: PasskeyPopupState; readonly asking: string; readonly install: boolean; readonly machineName?: (kernelId: string) => string | undefined }) {
  const chunk = useDeferredChunk(popup)
  const [dismissed, setDismissed] = useState<string | null>(null)
  useEffect(() => { if (popup.state() === "failed") void popup.load().catch(() => {}) }, [asking])
  if (chunk === "loading") return <CardOpening state={state} />
  if (chunk === "failed" && dismissed === asking) return null
  if (chunk === "failed") return <Overlay label="Approval" className="app-popup passkey-popup short-sheet" layer="app-popup-layer passkey-popup-layer" dismissible={!install} onClose={install ? () => undefined : () => setDismissed(asking)}>
    <div className="app-popup-body" data-passkey-chunk-failed>
      <ChunkLoadFailed message="This approval did not load." autoFocus />
    </div>
  </Overlay>
  return <chunk.PasskeyPopup state={state} machineName={machineName} />
})

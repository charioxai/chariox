// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useState, useSyncExternalStore } from "react"
import { createStore, type PasskeyPopupState } from "@chariox/terminal-domain"
import { ChunkLoadFailed } from "./chunk-load-failed.js"
import { withWindowDecoders } from "./data/window-decoders.js"
import { deferredChunk, useDeferredChunk } from "./deferred-chunk.js"
import { Overlay } from "./overlay.js"
import { usePasskeyHub } from "./passkey-context.js"

const popup = deferredChunk("passkey-popup", () => withWindowDecoders(import("./passkey-popup.js")))
export const loadPasskeyPopup = popup.load
const noInstallFailures = createStore<readonly never[]>([])

/** The passkey popup, its code loaded with the first prompt or failed install it shows: most pages never show one. */
export function ChunkedPasskeyPopup({ state, machineName }: { readonly state: PasskeyPopupState; readonly machineName?: (kernelId: string) => string | undefined }) {
  const hub = usePasskeyHub()
  const store = hub?.installFailures ?? noInstallFailures
  const getFailureCount = useCallback(() => store.get().length, [store])
  const installFailureCount = useSyncExternalStore(store.subscribe, getFailureCount)
  if (state.entries.length === 0 && installFailureCount === 0) return null
  // Review on a waiting approval asks again (`focus`), so it brings back a closed failure.
  const asking = [...state.entries.map(entry => entry.key), installFailureCount, state.focus?.nonce ?? 0].join(" ")
  // An App install waits for its owner and has no stripe to reopen it, so its failure stays until the reload, as the install popup does.
  const install = installFailureCount > 0 || state.entries.some(entry => entry.prompt.kind === "app_install")
  return <LoadedPasskeyPopup state={state} asking={asking} install={install} machineName={machineName} />
}

/**
 * `asking`: what the popup asks now. A popup whose code failed to load says so with a reload, since a run waits on its answer and the
 * kernel keeps the question; closing that hides it until something new is asked or Review asks again, which asks for the code again.
 */
function LoadedPasskeyPopup({ state, asking, install, machineName }: { readonly state: PasskeyPopupState; readonly asking: string; readonly install: boolean; readonly machineName?: (kernelId: string) => string | undefined }) {
  const chunk = useDeferredChunk(popup)
  const [dismissed, setDismissed] = useState<string | null>(null)
  useEffect(() => { if (popup.state() === "failed") void popup.load().catch(() => {}) }, [asking])
  if (chunk === "loading" || chunk === "failed" && dismissed === asking) return null
  if (chunk === "failed") return <Overlay label="Approval" className="app-popup passkey-popup" layer="app-popup-layer passkey-popup-layer" dismissible={!install} onClose={install ? () => undefined : () => setDismissed(asking)}>
    <ChunkLoadFailed message="This approval did not load." autoFocus />
  </Overlay>
  return <chunk.PasskeyPopup state={state} machineName={machineName} />
}

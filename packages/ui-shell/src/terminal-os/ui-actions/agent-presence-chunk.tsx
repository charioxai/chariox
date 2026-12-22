// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The agent presence layer (pointer, ring, pill and their rules) is not in the first paint: it loads as soon as the tab is a UI surface
// on a kernel, before any agent call can reach it, so the first call's pointer shows with no wait. A failed load stays silent (reported).
import { memo, useCallback, useSyncExternalStore } from "react"
import type { Store } from "@chariox/terminal-domain"
import { deferredChunk, useDeferredChunk } from "../deferred-chunk.js"
import type { UiPresence } from "./ui-presence.js"

export const agentPresence = deferredChunk("agent-presence.load", () => import("./agent-presence.js"))

const LoadedLayer = memo(function LoadedLayer({ presence }: { readonly presence: Store<UiPresence> }) {
  const loaded = useDeferredChunk(agentPresence)
  return typeof loaded === "string" ? null : <loaded.AgentPresenceLayer presence={presence} />
})

const LoadedPill = memo(function LoadedPill({ presence }: { readonly presence: Store<UiPresence> }) {
  const loaded = useDeferredChunk(agentPresence)
  return typeof loaded === "string" ? null : <loaded.AgentPresencePill presence={presence} />
})

export const AgentPresenceLayer = memo(function AgentPresenceLayer({ presence }: { readonly presence: Store<UiPresence> }) {
  const hasOverlay = useCallback(() => {
    const state = presence.get()
    return Boolean(state.pointer || state.ring)
  }, [presence])
  return useSyncExternalStore(presence.subscribe, hasOverlay) ? <LoadedLayer presence={presence} /> : null
})

export const AgentPresencePill = memo(function AgentPresencePill({ presence }: { readonly presence: Store<UiPresence> }) {
  const hasUsing = useCallback(() => presence.get().using.length > 0, [presence])
  return useSyncExternalStore(presence.subscribe, hasUsing) ? <LoadedPill presence={presence} /> : null
})

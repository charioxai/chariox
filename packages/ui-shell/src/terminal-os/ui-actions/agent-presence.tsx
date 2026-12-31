// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the person sees while an agent uses their screen: the agent's named pointer, the ring on the control it is about to use, and the
// pill in the top bar. Drawn from the shell UI host's presence; always on, never interactive. Loaded through agent-presence-chunk.tsx.
import { memo, useCallback, useRef, useSyncExternalStore } from "react"
import { AgentPointerMark } from "../../ui/agent-pointer-mark.js"
import type { Store } from "@chariox/terminal-domain"
import { installAgentPresenceStyles } from "../shell-sheets.js"
import { agentPresenceStyles } from "./agent-presence-styles.js"
import type { UiPresence } from "./ui-presence.js"

installAgentPresenceStyles(agentPresenceStyles)

type OverlaySlice = Pick<UiPresence, "pointer" | "ring">

export const AgentPresenceLayer = memo(function AgentPresenceLayer({ presence }: { readonly presence: Store<UiPresence> }) {
  const cache = useRef<OverlaySlice | null>(null)
  const getOverlay = useCallback((): OverlaySlice => {
    const { pointer, ring } = presence.get()
    if (cache.current && cache.current.pointer === pointer && cache.current.ring === ring) return cache.current
    const next: OverlaySlice = { pointer, ring }
    cache.current = next
    return next
  }, [presence])
  const { pointer, ring } = useSyncExternalStore(presence.subscribe, getOverlay)
  if (!pointer && !ring) return null
  const belowHeader = pointer ? pointer.y < 72 : false
  return <div className="ui-agent-layer" aria-hidden="true">
    {ring ? <div className="ui-agent-ring" data-color={ring.agent.colour} style={{ left: ring.rect.left - 3, top: ring.rect.top - 3, width: ring.rect.width + 6, height: ring.rect.height + 6 }} /> : null}
    {pointer ? <div className="ui-agent-pointer-wrap" data-below-header={belowHeader ? "true" : undefined}>
      <AgentPointerMark name={pointer.agent.name} color={pointer.agent.colour} left={pointer.x} top={pointer.y} />
    </div> : null}
  </div>
})

const usingNames = (names: readonly string[]) => (names.length > 1 ? `${names.slice(0, -1).join(", ")} and ${names.at(-1)}` : (names[0] ?? ""))

const usingVerb = (count: number) => ` ${count > 1 ? "are" : "is"} using your screen`

/** The top bar's pill, like a window reference: who is using the screen. No Stop of its own; the agent's Stop ends its turn. */
export const AgentPresencePill = memo(function AgentPresencePill({ presence }: { readonly presence: Store<UiPresence> }) {
  const getUsing = useCallback(() => presence.get().using, [presence])
  const using = useSyncExternalStore(presence.subscribe, getUsing)
  if (using.length === 0) return null
  return <div className="system-window-reference ui-agent-pill" role="status" data-color={using[0]!.colour}>
    <span className="ui-agent-dot" aria-hidden="true" />
    <span className="system-window-label">
      <span className="ui-agent-names">{usingNames(using.map(agent => agent.name))}</span>
      <span className="ui-agent-verb">{usingVerb(using.length)}</span>
    </span>
  </div>
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The carried agent's token/pane portal (the prototype's), with the same live transcript as its source. Its own chunk: a cold page
// carries nothing (carry-layer.tsx loads it on the first carry).
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { memo, useCallback, useEffect, useRef, useState, useSyncExternalStore, type PointerEvent as ReactPointerEvent } from "react"
import { reportUiError } from "./ui-error.js"
import { createPortal } from "react-dom"
import type { RoomAgent, RoomTranscript } from "@chariox/terminal-domain"
import { clampCarryRect, resizeCarryRect, type CarryRect } from "@chariox/terminal-os-model"
import { ActionControl } from "./action-control.js"
import { AgentPane } from "./agent-pane.js"
import { useCarryAgent, type CarriedAgent } from "./carry-state.js"
import { Icon } from "./icon.js"
import { ProviderIcon } from "./provider-icon.js"
import { formatShortcut } from "@chariox/terminal-os-model"
import { useKeyPlatform } from "./key-platform.js"
import { shownOnKernel, useKernelUnreachable } from "./kernel-unreachable.js"
import { carryStyles } from "./carry-styles.js"
import { installCarryStyles } from "./shell-sheets.js"

installCarryStyles(carryStyles)

const EMPTY_AUDIT: readonly never[] = []

type CarriedRoomSlice = {
  readonly listed: RoomAgent | undefined
  readonly transcript: RoomTranscript | undefined
  readonly phase: string
  readonly refreshing: boolean
}

export type Controls = NonNullable<ReturnType<typeof useCarryAgent>>
/** The follower trails the pointer by a little, kept on screen; moving it and drawing it again must agree. */
const followerPlace = (x: number, y: number) => ({ left: Math.min(window.innerWidth - 52, x + 18), top: Math.min(window.innerHeight - 52, y + 18) })
export const CarriedPane = memo(function CarriedPane({ carry, carried, shortcut }: { readonly carry: Controls; readonly carried: CarriedAgent; readonly shortcut: string }) {
  const platform = useKeyPlatform()
  const roomCache = useRef<CarriedRoomSlice | null>(null)
  const getCarriedSlice = useCallback((): CarriedRoomSlice => {
    const state = carried.session.state.get()
    const listed = state.agents.find(candidate => candidate.id === carried.target.agentId)
    const transcript = state.transcripts[carried.target.agentId]
    const prev = roomCache.current
    if (prev && prev.listed === listed && prev.transcript === transcript && prev.phase === state.phase && prev.refreshing === state.refreshing) return prev
    const next: CarriedRoomSlice = { listed, transcript, phase: state.phase, refreshing: state.refreshing }
    roomCache.current = next
    return next
  }, [carried.session, carried.target.agentId])
  const { listed, transcript, phase, refreshing } = useSyncExternalStore(carried.session.state.subscribe, getCarriedSlice)
  const unreachable = useKernelUnreachable(carry.navigator, carried.target.kernelId)
  const agent = listed && shownOnKernel(listed, unreachable)
  const token = useRef<HTMLDivElement>(null)
  const [entering, setEntering] = useState(false)
  useEffect(() => {
    if (carried.mode !== "panel") { setEntering(false); return }
    setEntering(true)
    const timer = setTimeout(() => setEntering(false), 150)
    return () => clearTimeout(timer)
  }, [carried.mode])
  const [gesture, setGesture] = useState<"dragging" | "resizing" | null>(null)
  const movement = useRef<{ readonly edge: string | null; readonly x: number; readonly y: number; readonly rect: CarryRect } | null>(null)
  useEffect(() => {
    if (phase === "ready" && !agent) { carry.forget(); reportUiError("carry", "The carried agent is no longer in its Room") }
  }, [phase, agent, carry])
  useEffect(() => {
    if (carried.mode !== "token" && gesture === null) return
    const move = (event: PointerEvent) => {
      if (document.hidden) return
      if (carried.mode === "token" && token.current && !event.ctrlKey) {
        const place = followerPlace(event.clientX, event.clientY)
        token.current.style.left = `${place.left}px`
        token.current.style.top = `${place.top}px`
      }
      const start = movement.current
      if (!start) return
      const viewport = { width: window.innerWidth, height: window.innerHeight }, delta = { x: event.clientX - start.x, y: event.clientY - start.y }
      carry.move(start.edge ? resizeCarryRect(start.rect, start.edge, delta, viewport) : clampCarryRect({ ...start.rect, x: start.rect.x + delta.x, y: start.rect.y + delta.y }, viewport))
    }
    const stop = () => { movement.current = null; setGesture(null) }
    document.addEventListener("pointermove", move, { passive: true }); document.addEventListener("pointerup", stop, { passive: true }); document.addEventListener("pointercancel", stop, { passive: true })
    return () => { document.removeEventListener("pointermove", move); document.removeEventListener("pointerup", stop); document.removeEventListener("pointercancel", stop) }
  }, [carry, carried.mode, gesture])
  if (!agent) return null
  const begin = (event: ReactPointerEvent<HTMLElement>, edge: string | null) => {
    if (event.button !== 0 || carried.restoreRect || (!edge && (event.target as Element).closest("button, input, select, textarea"))) return
    event.preventDefault(); event.stopPropagation(); carry.focus()
    movement.current = { edge, x: event.clientX, y: event.clientY, rect: carried.rect }
    event.currentTarget.setPointerCapture?.(event.pointerId)
    setGesture(edge ? "resizing" : "dragging")
  }
  const shell = document.querySelector(".shell")!
  const label = formatShortcut(shortcut, platform, "compact")
  return createPortal(<div className="carry-layer" aria-live="polite">
    {carried.mode === "token" ? <div ref={token} className={`carry-token${agent.status === "working" ? " working" : ""}`} style={followerPlace(carry.pointer.current.x, carry.pointer.current.y)} role="button" tabIndex={0} aria-label={`${agent.name} is travelling with you. Click or press ${label} to open.`} onClick={carry.toggle} onKeyDown={event => { if (event.key === "Enter" || event.key === " ") { event.preventDefault(); carry.toggle() } }}>
      <ProviderIcon provider={agent.provider} /><span className="carry-token-tail">{label}</span>
      <ActionControl action="agent.carry"><ToolbarButton className="carry-token-close" data-carry-action="close-token" label="Stop carrying the agent" onClick={event => { event.stopPropagation(); carry.forget() }} onKeyDown={event => event.stopPropagation()}><Icon name="close" /></ToolbarButton></ActionControl>
    </div> : <AgentPane interactionBrowser={carried.interactionBrowser} navigator={carry.navigator} kernelId={carried.target.kernelId} roomId={carried.target.sessionId} agent={agent} tab={carried.tab} session={carried.session} transcript={transcript} audit={EMPTY_AUDIT} active={carried.focused} focused={carried.focused} refreshing={refreshing} ready={phase === "ready"} onFocus={carry.focus} canControlGoal={carried.canControlGoal === true}
      floating={{ style: { left: carried.rect.x, top: carried.rect.y, width: carried.rect.width, height: carried.rect.height }, className: `carry-panel${entering ? " entering" : ""}${carried.restoreRect ? " maximized" : ""}${gesture ? ` ${gesture}` : ""}`, drag: event => begin(event, null),
        actions: <>
          <ActionControl action="agent.carry"><ToolbarButton className="pane-action" data-carry-action="collapse" data-tooltip-shortcut="carryAgent" data-tooltip="Collapse to cursor" data-tooltip-placement="bottom" label="Collapse to cursor" onClick={carry.collapse}><Icon name="minus" /></ToolbarButton></ActionControl>
          <ActionControl action="agent.carry"><ToolbarButton className="pane-action" data-carry-action="maximize" data-tooltip-shortcut="maximizeWindow" data-tooltip={carried.restoreRect ? "Restore" : "Maximize"} data-tooltip-placement="bottom" label={`${carried.restoreRect ? "Restore" : "Maximize"} carried agent`} onClick={carry.maximize}><Icon name="maximize" /></ToolbarButton></ActionControl>
          <ActionControl action="agent.carry"><ToolbarButton className="pane-action" data-carry-action="return" data-tooltip-shortcut="returnCarried" data-tooltip="Return agent to pane" data-tooltip-placement="bottom" label="Return agent to pane" onClick={carry.returnToPane}><Icon name="return" /></ToolbarButton></ActionControl>
        </>,
        handles: carried.restoreRect ? null : ["n", "e", "s", "w", "ne", "se", "sw", "nw"].map(edge => <span key={edge} className={`window-resize-handle carry-resize-handle resize-${edge}`} data-carry-resize={edge} aria-hidden="true" onPointerDown={event => begin(event, edge)} />),
      }} />}
  </div>, shell)
})

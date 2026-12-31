// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Carry is a view of the same kernel agent. Only its placement and prompt focus belong to this client.
import { createContext, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react"
import type { InteractionBrowser } from "./interaction-browser-region.js"
import type { AgentRef, Navigator, RoomSession } from "@chariox/terminal-domain"
import { carryTransition, returnCarriedAgent, type CarryAction, type CarryRect, type CarryState, type ShellState, type WindowTab } from "@chariox/terminal-os-model"

export interface CarriedAgent extends CarryState { readonly session: RoomSession; readonly interactionBrowser?: InteractionBrowser; readonly canControlGoal?: boolean }
type Change = (update: (state: ShellState) => ShellState) => void
export interface CarryControls {
  readonly carried: CarriedAgent | null
  readonly navigator: Navigator

  readonly pointer: React.RefObject<{ x: number; y: number }>
  start(target: AgentRef, tab: WindowTab, session: RoomSession, browser?: InteractionBrowser, canControlGoal?: boolean): void
  toggle(): void
  collapse(): void
  maximize(): void
  returnToPane(): void
  focus(): void
  releaseFocus(): void
  move(rect: CarryRect): void
  forget(): void
}
const CarryContext = createContext<CarryControls | null>(null)
export const useCarryAgent = () => useContext(CarryContext)

export function CarryProvider({ state, change, navigator, controlsRef, children }: { readonly state: ShellState | null; readonly change: Change | undefined; readonly navigator: Navigator; readonly controlsRef?: { current: CarryControls | null }; readonly children: ReactNode }) {
  const [carried, setCarried] = useState<CarryState | null>(null)
  const session = useRef<RoomSession | null>(null)
  const interactionBrowser = useRef<InteractionBrowser | undefined>(undefined)
  const canControlGoal = useRef(false)
  const pointer = useRef({ x: 0, y: 0 })
  const pointerReady = useRef(false)
  const latest = useRef(carried); latest.current = carried
  const hostRef = useRef({ state, change }); hostRef.current = { state, change }
  const viewport = () => ({ width: window.innerWidth, height: window.innerHeight })
  const currentPointer = () => {
    if (!pointerReady.current) {
      pointer.current.x = Math.round(window.innerWidth * .72)
      pointer.current.y = Math.round(window.innerHeight * .32)
      pointerReady.current = true
    }
    return pointer.current
  }
  const focusPrompt = () => window.requestAnimationFrame(() => {
    const hiddenBar = document.querySelector<HTMLElement>('.prompt-bar[data-desktop-hidden="true"], .prompt-bar[data-desktop-hidden-pending="true"], .prompt-bar[data-phone-folded="true"]')
    if (hiddenBar) hiddenBar.dispatchEvent(new Event("chariox:unfold-prompt"))
    const input = document.querySelector<HTMLTextAreaElement>("[data-prompt-input]")
    input?.focus()
    input?.setSelectionRange(input.value.length, input.value.length)
  })
  const workspace = (): CarryRect => {
    const bounds = document.querySelector(".window-layer")?.getBoundingClientRect()
    if (bounds?.width && bounds.height) return { x: bounds.left, y: bounds.top, width: bounds.width, height: bounds.height }
    const top = document.querySelector(".system-bar")?.getBoundingClientRect().bottom || 0
    const promptBar = document.querySelector<HTMLElement>(".prompt-bar")
    const bottom = promptBar && promptBar.dataset.desktopHidden !== "true" && promptBar.dataset.desktopHiddenPending !== "true" ? (promptBar.getBoundingClientRect().top || window.innerHeight) : window.innerHeight
    return { x: 0, y: top, width: window.innerWidth, height: Math.max(0, bottom - top) }
  }
  const bounds = () => ({ pointer: currentPointer(), viewport: viewport(), workspace: workspace() })
  const dispatch = (action: CarryAction) => setCarried(current => carryTransition(current, action))
  const boundsRef = useRef(bounds); boundsRef.current = bounds
  const hasCarried = carried !== null
  const carriedFocused = Boolean(carried?.focused)
  useEffect(() => {
    // Holding Control freezes the follower where it is, so it can be reached and clicked; touch drags never hover a cursor.
    const move = (event: PointerEvent) => { if (!event.ctrlKey && event.pointerType !== "touch") { pointer.current.x = event.clientX; pointer.current.y = event.clientY; pointerReady.current = true } }
    document.addEventListener("pointermove", move, { passive: true })
    return () => { document.removeEventListener("pointermove", move) }
  }, [])
  useEffect(() => {
    if (!carriedFocused) return
    const release = (event: PointerEvent) => {
      if (!latest.current?.focused) return
      if (!(event.target as Element).closest?.(".carry-panel, .carry-token, .prompt-bar, [data-carried-options]")) dispatch({ type: "focus", focused: false })
    }
    document.addEventListener("pointerdown", release, { passive: true })
    return () => { document.removeEventListener("pointerdown", release) }
  }, [carriedFocused])
  useEffect(() => {
    if (!hasCarried) return
    const resize = () => {
      if (!latest.current) return
      dispatch({ type: "resize", ...boundsRef.current() })
    }
    window.addEventListener("resize", resize)
    return () => { window.removeEventListener("resize", resize) }
  }, [hasCarried])
  const controls = useMemo<CarryControls>(() => ({
    carried: carried && session.current ? { ...carried, session: session.current, interactionBrowser: interactionBrowser.current, canControlGoal: canControlGoal.current } : null, navigator, pointer,
    start: (target, tab, room, browser, ownerCanControlGoal = false) => {
      const next = carryTransition(latest.current, { type: "start", shell: hostRef.current.state, target, tab, ...bounds() })
      if (next === latest.current) return
      session.current = room
      interactionBrowser.current = browser
      canControlGoal.current = ownerCanControlGoal
      setCarried(next)
      if (next?.mode === "panel") focusPrompt()
    },
    toggle: () => { dispatch({ type: "toggle", ...bounds() }); if (latest.current?.mode === "token") focusPrompt() },
    collapse: () => dispatch({ type: "collapse" }),
    focus: () => dispatch({ type: "focus", focused: true }),
    releaseFocus: () => dispatch({ type: "focus", focused: false }),
    move: rect => dispatch({ type: "move", rect }),
    maximize: () => { dispatch({ type: "maximize", ...bounds() }); focusPrompt() },
    returnToPane: () => {
      const destination = latest.current
      const applyChange = hostRef.current.change
      if (!destination || !applyChange) return
      applyChange(current => returnCarriedAgent(current, destination))
      setCarried(null); session.current = null; focusPrompt()
    },
    forget: () => { dispatch({ type: "forget" }); session.current = null },
  }), [carried, navigator])
  if (controlsRef) controlsRef.current = controls
  return <CarryContext.Provider value={controls}>{children}</CarryContext.Provider>
}

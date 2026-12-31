// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Pop-outs transfer window arrangement and retained editor state; the kernel owns saved content and operations.
// What the opener asks of a popped-out window is queued on that window in the opener's shell state (popout-queue.ts): saved, restored
// and handed to a starting pop-out together with the window, and cleared only with the window that shows it.
import { useEffect, useMemo, useRef, useState } from "react"
import { closeWindow, decodeShellState, encodeShellState, shownRoomTab, switchDesk, type ShellState, type WindowFrame, type WindowTab } from "@chariox/terminal-os-model"
import { applyWindowPopoutAction, isWindowPopoutAction, type WindowPopoutAction } from "./window-popout-actions.js"
import { applyRequests, isPopoutRequest, isPoppedOutFrame, markPoppedOut, poppedOutWindows, queueRequest, queuedRequests, reclaimWindow, storeReported, withoutPopoutMark, type PopoutRequest } from "./popout-queue.js"
import { popoutSourceId, windowPopoutTarget, type WindowPopoutTarget } from "./window-popout-target.js"
export { windowPopoutTarget } from "./window-popout-target.js"
import { reportUiError } from "./ui-error.js"
import type { ShellSession } from "./use-shell-state.js"

export type InitialPopoutHandle = { readonly deskId: string; readonly frameId: string; readonly popup: Window; readonly source: string; readonly storageUnavailable: boolean }

type Ready = Extract<ShellSession, { status: "ready" }>
type Target = WindowPopoutTarget
/** `ids` on an update: the requests the window it carries already shows, so the opener stores both in one change. */
type Message = { readonly kind: "request" | "state" | "update" | "return" | "action" | "report" | "deliver" | "probe" | "reclaimed"; readonly deskId: string; readonly frameId: string; readonly state?: string; readonly action?: WindowPopoutAction; readonly content?: unknown; readonly requests?: readonly PopoutRequest[]; readonly ids?: readonly string[] }

/** The one window a pop-out shows, as the opener hands it over: with its mark and queue, which the pop-out reads and drops. */
function isolatedWindow(state: ShellState, deskId: string, frameId: string): ShellState | null {
  const desk = state.desks.find(desk => desk.id === deskId)
  const frame = desk?.windows.find(frame => frame.id === frameId)
  return desk && frame ? { ...state, activeDeskId: desk.id, desks: [{ ...desk, windows: [{ ...frame, minimized: false }], focusedWindowId: frame.id, tiling: null }] } : null
}

export interface WindowPopoutContent {
  readonly version: unknown
  read(frame: WindowFrame): unknown
  receive(frame: WindowFrame, content: unknown): void
  /** Each document repeats `read` of a popped-out window to the other side every second, so the other side knows what work this document still owns and when it is gone. */
  receiveReport(frame: WindowFrame, content: unknown): void
}

/** How often each side of a pop-out reports its window's content to the other; also how often a pop-out announces itself and the opener re-sends queues. */
export const windowPopoutReportMs = 1000
/** After the opener starts, how long a popped-out window has to reattach before the opener takes it back as closed. */
export const popoutReattachMs = windowPopoutReportMs * 3

/** The Room a window action is about, when it is about one: such an action belongs to the browser tab that shows that Room. */
function roomOfAction(action: WindowPopoutAction): WindowTab | null {
  const at = (kernel: unknown, roomId: unknown): WindowTab | null => typeof kernel === "string" && typeof roomId === "string" ? { id: "", kind: "room", kernel, roomId } : null
  return action.kind === "room" ? at(action.tab.kernel, action.tab.roomId) : action.kind === "browser-page" || action.kind === "workflow-run" ? at(action.kernel, action.roomId) : null
}

const deskOf = (state: ShellState, frameId: string) => state.desks.find(desk => desk.windows.some(frame => frame.id === frameId))?.id
const frameIn = (state: ShellState, deskId: string, frameId: string) => state.desks.find(desk => desk.id === deskId)?.windows.find(frame => frame.id === frameId)
const emptyIds: readonly string[] = []

export function useWindowPopouts(session: ShellSession, href: string, content?: WindowPopoutContent, initialPopups?: readonly InitialPopoutHandle[]) {
  const view = document.defaultView!
  const target = useMemo(() => windowPopoutTarget(href), [href])
  const principal = session.status === "ready" ? session.principal : null
  const firstInitial = initialPopups?.[0]
  const storageUnavailable = useRef(firstInitial?.storageUnavailable ?? false)
  const source = useMemo(() => {
    if (target) return target.source
    if (!principal) return null
    if (firstInitial?.source) {
      storageUnavailable.current = firstInitial.storageUnavailable
      return firstInitial.source
    }
    const resolved = popoutSourceId(view, principal)
    storageUnavailable.current = resolved.storageUnavailable
    return resolved.source
  }, [principal, target, view, firstInitial?.source, firstInitial?.storageUnavailable])
  const current = useRef<{ session: Ready | null; content?: WindowPopoutContent }>({ session: null })
  current.current = { session: session.status === "ready" ? session : null, content }
  const channel = useRef<BroadcastChannel | null>(null)
  // The opener's live handles to its pop-outs; a popped-out window without one (after the opener reloaded) waits `popoutReattachMs` for it.
  const owned = useRef(new Map<string, { deskId: string; popup: Window }>())
  const drainedInitial = useRef(new WeakSet<InitialPopoutHandle>())
  useEffect(() => {
    if (!initialPopups || initialPopups.length === 0 || target) return
    let reportedStorage = false
    for (const handle of initialPopups) {
      if (drainedInitial.current.has(handle)) continue
      drainedInitial.current.add(handle)
      if (handle.popup.closed) continue
      if (!owned.current.has(handle.frameId)) {
        owned.current.set(handle.frameId, { deskId: handle.deskId, popup: handle.popup })
      }
      if (handle.storageUnavailable && !reportedStorage) {
        reportedStorage = true
        reportUiError("popout.storage", "Browser tab storage is unavailable")
      }
      current.current.session?.change(state => markPoppedOut(state, handle.deskId, handle.frameId))
    }
  }, [initialPopups, target])
  // When this tab's pop-out channel opened with a ready session (not when the hook first rendered, which can be long before).
  const startedAt = useRef(Date.now())
  // Windows taken back because their pop-out did not reattach after the opener started: a pop-out showing up later for one is closed.
  const timedOut = useRef(new Set<string>())
  // In a pop-out: the requests it carried out, and those not yet reported to the opener with the window that shows them.
  const carriedOut = useRef(new Set<string>())
  const unreported = useRef(new Set<string>())
  // The ids carried out as of this render: the state rendered now shows them (a request's change and its count render together).
  const rendered = useRef<readonly string[]>(emptyIds)
  rendered.current = unreported.current.size ? [...unreported.current] : emptyIds
  const readyState = session.status === "ready" ? session.state : null
  const hasPoppedOut = useMemo(() => !target && readyState !== null && poppedOutWindows(readyState).length > 0, [target, readyState])
  const [carried, setCarried] = useState(0)
  const [received, setReceived] = useState(false)
  const initialized = useRef(false)
  useEffect(() => {
    if (!principal || !source || typeof view.BroadcastChannel !== "function") return
    const link = new view.BroadcastChannel(`chariox-window-popout:${encodeURIComponent(principal)}:${source}`)
    channel.current = link
    const post = (message: Message) => link.postMessage(message)
    startedAt.current = Date.now()
    /** In a pop-out: carries out requests not carried out yet; their ids go back with the next update, which carries the window they changed. */
    const carryOut = (requests: unknown) => {
      const ready = current.current.session
      if (!target || !ready || !Array.isArray(requests)) return
      const valid = requests.filter(isPopoutRequest)
      if (valid.length !== requests.length) reportUiError("popout.requests", "A window request could not be received")
      const fresh = valid.filter(request => !carriedOut.current.has(request.id))
      for (const request of fresh) carriedOut.current.add(request.id)
      for (const request of valid) unreported.current.add(request.id)
      if (fresh.length) { ready.change(state => applyRequests(state, target.deskId, target.frameId, fresh)); view.focus() }
      if (valid.length) setCarried(count => count + 1)
    }
    /** The opener's answer to a starting pop-out: its window with its queue, from one state. */
    const startReply = (ready: Ready, deskId: string, frameId: string) => {
      const state = isolatedWindow(ready.state, deskId, frameId)
      if (state) post({ kind: "state", deskId, frameId, state: encodeShellState(state, ready.principal), content: current.current.content?.read(state.desks[0]!.windows[0]!) })
    }
    // A pop-out retains its opener across either tab's reload. The native message
    // supplies the actual Window handle so close/focus still work after reloading.
    const claim = (event: MessageEvent) => {
      const message = event.data
      const ready = current.current.session
      if (target || event.origin !== view.location.origin || !event.source || !ready || message?.kind !== "chariox-window-popout" || message.source !== source) return
      if (!isolatedWindow(ready.state, message.deskId, message.frameId)) return
      const popup = event.source as Window
      if (popup.closed || typeof popup.close !== "function" || typeof popup.focus !== "function") return
      // A window taken back here because its pop-out did not come back in time stays here: that late pop-out closes.
      if (timedOut.current.has(message.frameId) && !isPoppedOutFrame(frameIn(ready.state, message.deskId, message.frameId))) { post({ kind: "reclaimed", deskId: message.deskId, frameId: message.frameId }); return }
      const previous = owned.current.get(message.frameId)
      if (previous?.popup === popup) return
      owned.current.set(message.frameId, { deskId: message.deskId, popup })
      // A pop-out reloading as its old page's return arrived takes its window back, as it was.
      ready.change(state => markPoppedOut(state, message.deskId, message.frameId))
      // A reload request may arrive before the native opener message restores ownership. A pop-out that already has its window answers
      // this state with its window as it is now, so what changed there while this tab was away is stored here.
      startReply(ready, message.deskId, message.frameId)
    }
    const announce = () => {
      if (target) view.opener?.postMessage({ kind: "chariox-window-popout", ...target }, view.location.origin)
    }
    view.addEventListener("message", claim)
    link.onmessage = (event: MessageEvent<unknown>) => {
      const message = event.data as Partial<Message> | null
      const ready = current.current.session
      if (!message || !ready || typeof message.deskId !== "string" || typeof message.frameId !== "string") return
      const owner = owned.current.get(message.frameId)
      if (target ? message.frameId !== target.frameId || message.deskId !== target.deskId : !owner || owner.deskId !== message.deskId) return
      if (!target && message.kind === "request") { startReply(ready, message.deskId, message.frameId); return }
      if (!target && message.kind === "action") {
        const action = message.action
        if (!isWindowPopoutAction(action)) { reportUiError("popout.action", "The window action could not be received"); return }
        if (dispatch(action) === "here") view.focus()
        return
      }
      // The opener is looking for its pop-outs (it reloaded): answer from here, since a background tab's timers may be throttled.
      if (target && message.kind === "probe") { announce(); return }
      // The opener took this window back while this browser tab was away: it closes.
      if (target && message.kind === "reclaimed") { view.close(); return }
      // The opener's queue for this window. Before this window has its state it waits: the state brings the queue again.
      if (target && message.kind === "deliver") {
        if (initialized.current) carryOut(message.requests)
        return
      }
      if (message.kind === "report") {
        const frame = frameIn(ready.state, message.deskId, message.frameId)
        if (frame) current.current.content?.receiveReport(frame, message.content)
        return
      }
      if (typeof message.state !== "string") return
      const decoded = decodeShellState(message.state, ready.principal)
      if (decoded.kind !== "restored") { reportUiError("popout.state", "The window arrangement could not be received"); return }
      // A state for a window that already has one: the opener (re)attached, as after its reload, holding what it saved, which may be older
      // than this window (updates sent while it was away went unheard). This window stays as it is and goes to the opener at once, with the
      // ids of the opener's queue that it already shows; requests in that queue not carried out yet are carried out first.
      if (target && message.kind === "state" && initialized.current) {
        carryOut(queuedRequests(decoded.state, message.deskId, message.frameId))
        setCarried(count => count + 1)
        return
      }
      const frame = frameIn(decoded.state, message.deskId, message.frameId)
      if (!frame) {
        if (!target && owner && (message.kind === "update" || message.kind === "return")) {
          owned.current.delete(message.frameId)
          ready.change(state => switchDesk(closeWindow(switchDesk(state, message.deskId!), message.frameId!), state.activeDeskId))
          owner.popup.close()
        }
        return
      }
      if ((message.kind === "state" && target) || (!target && (message.kind === "update" || message.kind === "return"))) current.current.content?.receive(frame, message.content)
      if (target && message.kind === "state") {
        initialized.current = true
        // The queue rides on the window: carried out after the state, so nothing from the state undoes it.
        ready.change(() => withoutPopoutMark(decoded.state)); setReceived(true)
        carryOut(queuedRequests(decoded.state, message.deskId, message.frameId))
      } else if (!target && message.kind === "update") {
        const ids = Array.isArray(message.ids) ? message.ids.filter((id): id is string => typeof id === "string") : []
        ready.change(state => storeReported(state, message.deskId!, frame, ids))
      } else if (!target && message.kind === "return") {
        owned.current.delete(message.frameId)
        const ids = Array.isArray(message.ids) ? message.ids.filter((id): id is string => typeof id === "string") : []
        ready.change(state => reclaimWindow(state, message.deskId!, message.frameId!, frame, ids))
      }
    }
    if (target) { announce(); post({ kind: "request", deskId: target.deskId, frameId: target.frameId }) }
    // The opener asks its popped-out windows to reattach as soon as it can hear them.
    else if (current.current.session) for (const { deskId, frameId } of poppedOutWindows(current.current.session.state)) if (!owned.current.get(frameId)) post({ kind: "probe", deskId, frameId })
    return () => { view.removeEventListener("message", claim); link.close(); channel.current = null }
  }, [principal, source, target, view])
  // Only run the 1 Hz report/reclaim timer in a pop-out or while the opener actually has popped-out windows.
  useEffect(() => {
    if (!principal || !source || typeof view.BroadcastChannel !== "function" || (!target && !hasPoppedOut)) return
    const post = (message: Message) => channel.current?.postMessage(message)
    const announce = () => {
      if (target) view.opener?.postMessage({ kind: "chariox-window-popout", ...target }, view.location.origin)
    }
    const report = (deskId: string, frameId: string) => {
      const frame = current.current.session ? frameIn(current.current.session.state, deskId, frameId) : undefined
      if (frame && current.current.content) post({ kind: "report", deskId, frameId, content: current.current.content.read(frame) })
    }
    const runTick = () => {
      if (target) { announce(); report(target.deskId, target.frameId); return }
      const ready = current.current.session
      if (!ready) return
      for (const { deskId, frameId } of poppedOutWindows(ready.state)) {
        const entry = owned.current.get(frameId)
        if (entry && !entry.popup.closed) {
          report(deskId, frameId)
          // A delivery the pop-out missed (its session was still loading, or its channel was being made again) is sent again.
          const queue = queuedRequests(ready.state, deskId, frameId)
          if (queue.length) post({ kind: "deliver", deskId, frameId, requests: queue })
        } else if (entry) reclaim(deskId, frameId)
        else if (Date.now() - startedAt.current >= popoutReattachMs) { timedOut.current.add(frameId); reclaim(deskId, frameId) }
        // Not reattached yet after the opener's start: ask it to answer (its message handler runs even when its timers are throttled).
        else post({ kind: "probe", deskId, frameId })
      }
    }
    let tick: number | null = null
    const stop = () => {
      if (tick === null) return
      view.clearInterval(tick)
      tick = null
    }
    const start = () => {
      if (tick !== null || view.document.hidden) return
      tick = view.setInterval(runTick, windowPopoutReportMs)
    }
    const onVisibility = () => {
      if (view.document.hidden) stop()
      else { runTick(); start() }
    }
    view.document.addEventListener("visibilitychange", onVisibility)
    start()
    return () => {
      view.document.removeEventListener("visibilitychange", onVisibility)
      stop()
    }
  }, [principal, source, target, hasPoppedOut, view])
  useEffect(() => {
    if (!target || !received || session.status !== "ready") return
    const frame = frameIn(session.state, target.deskId, target.frameId)
    // The state rendered here already shows every request carried out so far: their ids travel with it.
    const ids = [...unreported.current]
    unreported.current.clear()
    channel.current?.postMessage({ kind: "update", deskId: target.deskId, frameId: target.frameId, state: encodeShellState(session.state, session.principal), content: frame ? current.current.content?.read(frame) : undefined, ...(ids.length ? { ids } : {}) } satisfies Message)
  }, [target, received, session.status === "ready" ? session.state : null, content?.version, carried])
  /** A popped-out window whose pop-out is gone (closed, or not back after the opener reloaded) comes back here with its queue carried out. */
  function reclaim(deskId: string, frameId: string) {
    owned.current.delete(frameId)
    current.current.session?.change(state => isPoppedOutFrame(frameIn(state, deskId, frameId)) ? reclaimWindow(state, deskId, frameId) : state)
  }
  /** Whether a popped-out window's pop-out can still take requests: it is attached, or may still reattach after the opener's start. */
  const reachable = (frameId: string) => {
    const entry = owned.current.get(frameId)
    return entry ? !entry.popup.closed : Date.now() - startedAt.current < popoutReattachMs
  }
  const open = (deskId: string, frameId: string): { readonly opened: true } | { readonly opened: false; readonly reason: string } => {
    const blocked = (scope: string, reason: string) => { reportUiError(scope, reason); return { opened: false as const, reason } }
    const ready = current.current.session
    if (!ready) return { opened: false, reason: "The shell is still loading." }
    const existing = owned.current.get(frameId)
    if (existing && !existing.popup.closed) { existing.popup.focus(); return { opened: true } }
    if (!channel.current || !source) return blocked("popout.open", "This browser has no BroadcastChannel")
    const url = new URL(href)
    url.searchParams.set("popout", frameId); url.searchParams.set("desk", deskId); url.searchParams.set("source", source)
    const popup = view.open(url.toString(), `chariox-popout-${source}-${deskId}-${frameId}`)
    if (!popup) return blocked("popout.open", "The browser blocked the pop-up")
    if (storageUnavailable.current) reportUiError("popout.storage", "Browser tab storage is unavailable")
    owned.current.set(frameId, { deskId, popup })
    ready.change(state => markPoppedOut(state, deskId, frameId))
    return { opened: true }
  }
  const close = (frameId: string) => {
    const entry = owned.current.get(frameId)
    owned.current.delete(frameId)
    entry?.popup.close()
    current.current.session?.change(state => closeWindow(state, frameId))
  }
  /**
   * The one way to ask something of a popped-out window: queued on the window in the opener's state, then sent to its pop-out. A window
   * whose pop-out is gone is taken back first, so the request lands here after the older ones. Returns whether a pop-out takes it.
   */
  const ask = (deskId: string, frameId: string, request: PopoutRequest): boolean => {
    const ready = current.current.session
    if (!ready || !isPoppedOutFrame(frameIn(ready.state, deskId, frameId))) return false
    if (!reachable(frameId)) { reclaim(deskId, frameId); return false }
    const queue = [...queuedRequests(ready.state, deskId, frameId), request]
    ready.change(state => queueRequest(state, deskId, frameId, request))
    channel.current?.postMessage({ kind: "deliver", deskId, frameId, requests: queue } satisfies Message)
    owned.current.get(frameId)?.popup.focus()
    return true
  }
  /** Brings a window open in its own browser tab forward, asking it to show `tabId` (on `agentId`) when given; false when it is not popped out. */
  const focus = (frameId: string, tabId?: string, agentId?: string) => {
    const ready = current.current.session
    const deskId = ready ? deskOf(ready.state, frameId) : undefined
    if (!deskId) return false
    if (tabId) return ask(deskId, frameId, { id: crypto.randomUUID(), show: { tabId, ...(agentId ? { agentId } : {}) } })
    const entry = owned.current.get(frameId)
    if (!entry || entry.popup.closed) return false
    entry.popup.focus(); return true
  }
  /**
   * The one router for requests about a Room (show it on an agent, reveal a conversation line, open a Browser page, show a workflow run):
   * the browser tab that shows the Room carries them out. "popped-out" when a pop-out takes it.
   */
  const dispatch = (action: WindowPopoutAction): "popped-out" | "here" => {
    const ready = current.current.session
    const room = roomOfAction(action)
    const shown = ready && room ? shownRoomTab(ready.state, room) : null
    const deskId = ready && shown ? deskOf(ready.state, shown.frame.id) : undefined
    if (shown && deskId && ask(deskId, shown.frame.id, { id: crypto.randomUUID(), action })) return "popped-out"
    current.current.session?.change(state => applyWindowPopoutAction(state, action))
    return "here"
  }
  /** Shows a Room a window already shows, on the tab's agent, wherever that window is; false when no window here shows it (a pop-out only
   * knows its own window, so it then asks the opener). */
  const showRoom = (tab: WindowTab): boolean => {
    const ready = current.current.session
    if (!ready || !shownRoomTab(ready.state, tab)) return false
    dispatch({ kind: "room", tab })
    return true
  }
  const changeWindows = (action: WindowPopoutAction) => {
    if (target) channel.current?.postMessage({ kind: "action", deskId: target.deskId, frameId: target.frameId, action } satisfies Message)
    else dispatch(action)
  }
  const returnWindow = () => {
    const ready = current.current.session
    if (!target || !ready) return
    const frame = frameIn(ready.state, target.deskId, target.frameId)
    // The returned state shows the requests carried out up to its render: those go with it; the opener carries out the rest, once.
    const ids = rendered.current
    channel.current?.postMessage({ kind: "return", deskId: target.deskId, frameId: target.frameId, state: encodeShellState(ready.state, ready.principal), content: frame ? current.current.content?.read(frame) : undefined, ...(ids.length ? { ids } : {}) } satisfies Message)
    view.close()
  }
  const latestActions = useRef({ showRoom, open, close, focus, returnWindow, changeWindows })
  latestActions.current = { showRoom, open, close, focus, returnWindow, changeWindows }
  const stableActions = useMemo(() => ({
    showRoom: (tab: WindowTab) => latestActions.current.showRoom(tab),
    isPoppedOut: (frameId: string) => { const entry = owned.current.get(frameId); return !!entry && !entry.popup.closed },
    open: (deskId: string, frameId: string) => latestActions.current.open(deskId, frameId),
    close: (frameId: string) => latestActions.current.close(frameId),
    focus: (frameId: string, tabId?: string, agentId?: string) => latestActions.current.focus(frameId, tabId, agentId),
    returnWindow: () => latestActions.current.returnWindow(),
    changeWindows: (action: WindowPopoutAction) => latestActions.current.changeWindows(action),
  }), [])
  return { ...stableActions, child: target !== null, state: target && received && session.status === "ready" ? isolatedWindow(session.state, target.deskId, target.frameId) : null }
}

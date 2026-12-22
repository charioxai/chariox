// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The pop-out handoff's state: what the opener asks of a window open in its own browser tab lives on that window, in the opener's shell
// state. So it is saved by the same write as the window, restored with it, and handed to a starting pop-out with it. A request leaves the
// queue only in the change that stores the window the pop-out reports as showing it.
import { activateWindowTab, isFrameVisibleOnDesk, minimizeWindow, revealWindow, showRoomAgent, switchDesk, type Desk, type ShellState, type WindowFrame } from "@chariox/terminal-os-model"
import { applyWindowPopoutAction, isWindowPopoutAction, type WindowPopoutAction } from "./window-popout-actions.js"

/**
 * Something the opener asks of a popped-out window: show one of its tabs (on an agent), or carry out an action about its Room (show the
 * Room on an agent, with a conversation line to reveal; open a Browser page; show a workflow run). The id is what the pop-out acknowledges.
 */
export type PopoutRequest = { readonly id: string } & ({ readonly show: { readonly tabId: string; readonly agentId?: string } } | { readonly action: WindowPopoutAction })

/** On a window of the opener: it is open in its own browser tab, with the requests that tab has not yet shown. */
interface PopoutMark { readonly requests: readonly PopoutRequest[] }

export function isPopoutRequest(value: unknown): value is PopoutRequest {
  const request = value as Partial<{ id: unknown; show: { tabId?: unknown; agentId?: unknown }; action: unknown }> | null
  if (!request || typeof request.id !== "string") return false
  if (request.show) return typeof request.show.tabId === "string" && (request.show.agentId === undefined || typeof request.show.agentId === "string")
  return isWindowPopoutAction(request.action)
}

function markOf(frame: WindowFrame | undefined): PopoutMark | null {
  const mark = frame?.popout as { requests?: unknown } | undefined
  return mark && Array.isArray(mark.requests) ? { requests: mark.requests.filter(isPopoutRequest) } : null
}

const frameOf = (state: ShellState, deskId: string, frameId: string) => state.desks.find(desk => desk.id === deskId)?.windows.find(frame => frame.id === frameId)

/** Whether the window is open in its own browser tab, as the opener's state has it (also after the opener reloaded). */
export const isPoppedOutFrame = (frame: WindowFrame | undefined): boolean => Array.isArray((frame?.popout as { requests?: unknown } | undefined)?.requests)

/** The requests a popped-out window has not shown yet. */
export const queuedRequests = (state: ShellState, deskId: string, frameId: string): readonly PopoutRequest[] => markOf(frameOf(state, deskId, frameId))?.requests ?? []

/** Every window the opener's state has as popped out. */
export function poppedOutWindows(state: ShellState): readonly { readonly deskId: string; readonly frameId: string }[] {
  return state.desks.flatMap(desk => desk.windows.filter(isPoppedOutFrame).map(frame => ({ deskId: desk.id, frameId: frame.id })))
}

/** Edits one window of a Desk with structural sharing (0 Desk structuredClone calls); the Desk the person looks at stays the same. */
function editFrame(state: ShellState, deskId: string, frameId: string, update: (frame: WindowFrame) => WindowFrame): ShellState {
  const deskIndex = state.desks.findIndex(desk => desk.id === deskId)
  if (deskIndex === -1) return state
  const currentDesk = state.desks[deskIndex]!
  const frameIndex = currentDesk.windows.findIndex(candidate => candidate.id === frameId)
  if (frameIndex === -1) return state
  const currentFrame = currentDesk.windows[frameIndex]!
  const nextFrame = update(currentFrame)
  let windows: WindowFrame[] | null = nextFrame === currentFrame ? null : [...currentDesk.windows]
  if (windows) windows[frameIndex] = nextFrame
  for (let i = 0; i < currentDesk.windows.length; i += 1) {
    const candidate = (windows ?? currentDesk.windows)[i]!
    if (candidate.maximized && !candidate.minimized && candidate.id !== currentDesk.focusedWindowId && isFrameVisibleOnDesk(currentDesk, candidate)) {
      if (!windows) windows = [...currentDesk.windows]
      windows[i] = { ...candidate, maximized: false }
    }
  }
  if (!windows) return state
  const desks = [...state.desks] as [Desk, ...Desk[]]
  desks[deskIndex] = { ...currentDesk, windows }
  return { ...state, desks }
}

/** The window goes to its own browser tab: minimized here, marked, keeping any requests it still has. */
export function markPoppedOut(state: ShellState, deskId: string, frameId: string): ShellState {
  const requests = queuedRequests(state, deskId, frameId)
  return editFrame(switchDesk(minimizeWindow(switchDesk(state, deskId), frameId), state.activeDeskId), deskId, frameId, frame => ({ ...frame, popout: { requests: [...requests] } }))
}

/** Adds a request to a popped-out window's queue. */
export function queueRequest(state: ShellState, deskId: string, frameId: string, request: PopoutRequest): ShellState {
  if (!isPoppedOutFrame(frameOf(state, deskId, frameId))) return state
  return editFrame(state, deskId, frameId, frame => ({ ...frame, popout: { requests: [...queuedRequests(state, deskId, frameId), structuredClone(request)] } }))
}

/**
 * The window as its pop-out reports it, with the ids of the requests it already shows: stored here, still minimized and marked, with exactly
 * those requests out of its queue. One change, so the saved state and a startup reply never pair a window with the wrong queue.
 */
export function storeReported(state: ShellState, deskId: string, reported: WindowFrame, ids: readonly string[]): ShellState {
  const current = frameOf(state, deskId, reported.id)
  if (!current) return state
  const shown = new Set(ids)
  const left = queuedRequests(state, deskId, reported.id).filter(request => !shown.has(request.id))
  return editFrame(state, deskId, reported.id, () => ({ ...structuredClone(reported), minimized: true, popout: { requests: left } }))
}

/** Carries out requests on a window here, in order; the Desk the person looks at stays the same. */
export function applyRequests(state: ShellState, deskId: string, frameId: string, requests: readonly PopoutRequest[]): ShellState {
  if (requests.length === 0) return state
  const onDesk = requests.reduce((next, request) => "show" in request
    ? showRoomAgentIn(activateWindowTab(next, deskId, frameId, request.show.tabId), frameId, request.show.tabId, request.show.agentId)
    : applyWindowPopoutAction(next, request.action), switchDesk(state, deskId))
  return switchDesk(onDesk, state.activeDeskId)
}

const showRoomAgentIn = (state: ShellState, frameId: string, tabId: string, agentId: string | undefined) => agentId ? showRoomAgent(state, frameId, tabId, agentId) : state

/**
 * A window back from its browser tab (returned, closed, or not reattached after the opener reloaded): shown here, as reported when it came
 * with a report, with the queued requests that report does not already show carried out here and its mark gone, all in one change, so
 * nothing older lands after a newer request and nothing shown is asked again.
 */
export function reclaimWindow(state: ShellState, deskId: string, frameId: string, reported?: WindowFrame, shownIds: readonly string[] = []): ShellState {
  const shown = new Set(shownIds)
  const requests = queuedRequests(state, deskId, frameId).filter(request => !shown.has(request.id))
  const stored = reported ? storeReported(state, deskId, reported, []) : state
  const unmarked = editFrame(stored, deskId, frameId, frame => {
    if (!("popout" in frame)) return frame
    const { popout: _, ...rest } = frame
    return rest
  })
  return applyRequests(revealWindow(switchDesk(unmarked, deskId), frameId), deskId, frameId, requests)
}

/** The pop-out's own copy of its window carries no mark: the queue is the opener's. */
export function withoutPopoutMark(state: ShellState): ShellState {
  if (!state.desks.some(desk => desk.windows.some(isPoppedOutFrame))) return state
  const desks = state.desks.map(desk => {
    if (!desk.windows.some(isPoppedOutFrame)) return desk
    const windows = desk.windows.map(frame => {
      if (!("popout" in frame)) return frame
      const { popout: _, ...rest } = frame
      return rest
    })
    return { ...desk, windows }
  }) as [Desk, ...Desk[]]
  return { ...state, desks }
}

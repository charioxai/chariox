// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Carries out an agent's call on this screen so the person sees it happen: the agent's named pointer moves to the control, a ring shows
// on it, then the same function the control calls runs. The pill names every agent using the screen until 3 s after its last call.
// Nothing here can be turned off by the agent, and the person's own clicks never cancel a call; the agent's Stop does.
import type { KernelId, Store, UiAgent, UiCall, UiSurfaceHost } from "@chariox/terminal-domain"
// Imported from its own module, not the package index: only the UI surface's chunks load the hub.
import { UiActionFailure } from "@chariox/terminal-domain/dist/ui-surface/ui-surface-hub.js"
import { activeDesk } from "@chariox/terminal-os-model"

import type { ShellUiContext } from "./shell-ui-actions.js"
import type { UiPresence, UiRect } from "./ui-presence.js"

/** How long the pointer glides to a control, how long the ring shows before the action, and how long the pill stays after the last call. */
export const presenceTiming = { glideMs: 450, ringMs: 350, highlightMs: 1_200, lingerMs: 3_000 } as const

export interface ShellUiHostDeps {
  /** The shell as it is now: read at each call, so an action sees the latest windows and machines. */
  readonly context: () => ShellUiContext | null
  /** Where the controls are; the shell's document. */
  readonly root: () => ParentNode
  /** Where the host shows who is using the screen; the shell owns it, so its pill and pointer read it before this host loads. */
  readonly presence: Store<UiPresence>
  /** Called after an agent action opens or focuses a surface (app, Browser, Room, Project, window) so overlays can step aside (Row 1372). */
  readonly onSurfaceOpened?: () => void
  /** Returns true when the agent is already known to be stopped/idle so its presence clears at once instead of lingering. */
  readonly isAgentStopped?: (agentId: string) => boolean
  readonly wait?: (delayMs: number, signal: AbortSignal) => Promise<void>
  readonly schedule?: (run: () => void, delayMs: number) => () => void
}

export interface ShellUiHost extends UiSurfaceHost {
  /** Clears an agent's presence immediately (zero linger), e.g. when its turn stops. */
  clearAgent(agentId: string): void
  /** Clears every agent tied only to a kernel that just disconnected or went away. */
  clearKernel(kernelId: KernelId): void
  /** True while the agent has an active UI call running on this surface. */
  isActive(agentId: string): boolean
}

const surfaceOpeningActions = new Set(["app.open", "app.open_installed", "app.open_link", "room.open", "project.open", "window.focus"])

const wait = (delayMs: number, signal: AbortSignal) => new Promise<void>((resolve, reject) => {
  if (signal.aborted) { reject(cancelled()); return }
  const onAbort = () => { clearTimeout(timer); reject(cancelled()) }
  const timer = setTimeout(() => { signal.removeEventListener("abort", onAbort); resolve() }, delayMs)
  signal.addEventListener("abort", onAbort, { once: true })
})

const cancelled = () => new UiActionFailure("CANCELLED", "The agent was stopped")

/** The catalogue and its handlers load with the first registration or call, not with the shell's first paint. */
const shellActions = () => import("./shell-ui-actions.js")
const declaredNames = async (): Promise<ReadonlySet<string>> => new Set((await import("./shell-ui-catalogue.js")).shellUiDeclarations.map(declaration => declaration.name))

const rectOf = (element: Element): UiRect => {
  const box = element.getBoundingClientRect()
  return { left: box.left, top: box.top, width: box.width, height: box.height }
}

/** A window is pointed at by its header; the phone switcher at its lower-right rim (off the title); anything else at its middle. */
const tipOf = (control: string, rect: UiRect, element?: Element) => {
  if (element?.matches?.('.phone-controls [data-action="window-switcher"]')) {
    return { x: Math.max(rect.left, rect.left + rect.width - 4), y: Math.max(rect.top, rect.top + rect.height - 12) }
  }
  return { x: rect.left + rect.width / 2, y: control.startsWith("window:") ? rect.top + Math.min(16, rect.height / 2) : rect.top + rect.height / 2 }
}

export function createShellUiHost(deps: ShellUiHostDeps): ShellUiHost {
  const presence = deps.presence
  const pause = deps.wait ?? wait
  const schedule = deps.schedule ?? ((run, delayMs) => { const timer = setTimeout(run, delayMs); return () => clearTimeout(timer) })
  const active = new Map<string, number>()
  const lingering = new Map<string, () => void>()
  const agentKernels = new Map<string, Set<KernelId>>()

  const removeAgent = (agentId: string) => {
    lingering.get(agentId)?.()
    lingering.delete(agentId)
    active.delete(agentId)
    agentKernels.delete(agentId)
    presence.update(current => {
      const nextPointer = current.pointer?.agent.id === agentId ? null : current.pointer
      const nextRing = current.ring?.agent.id === agentId ? null : current.ring
      const nextUsing = current.using.filter(each => each.id !== agentId)
      if (nextPointer === current.pointer && nextRing === current.ring && nextUsing.length === current.using.length) return current
      return { pointer: nextPointer, ring: nextRing, using: nextUsing }
    })
  }

  const begin = (call: UiCall) => {
    const agent = call.agent
    lingering.get(agent.id)?.()
    lingering.delete(agent.id)
    active.set(agent.id, (active.get(agent.id) ?? 0) + 1)
    let kernels = agentKernels.get(agent.id)
    if (!kernels) {
      kernels = new Set<KernelId>()
      agentKernels.set(agent.id, kernels)
    }
    kernels.add(call.kernelId)
    presence.update(current => current.using.some(each => each.id === agent.id) ? current : { ...current, using: [...current.using, agent] })
  }
  const end = (agent: UiAgent, immediate: boolean) => {
    const currentActive = active.get(agent.id)
    if (currentActive === undefined) {
      if (immediate || deps.isAgentStopped?.(agent.id)) removeAgent(agent.id)
      return
    }
    const left = currentActive - 1
    if (left > 0) { active.set(agent.id, left); return }
    active.delete(agent.id)
    if (immediate || deps.isAgentStopped?.(agent.id)) {
      removeAgent(agent.id)
      return
    }
    presence.update(current => current.ring?.agent.id === agent.id ? { ...current, ring: null } : current)
    lingering.set(agent.id, schedule(() => {
      lingering.delete(agent.id)
      if (active.has(agent.id)) return
      removeAgent(agent.id)
    }, presenceTiming.lingerMs))
  }

  /** Moves the pointer to a control and rings it; false when the control is not on screen. */
  const show = async (agent: UiAgent, control: string | null, signal: AbortSignal, ringMs: number): Promise<boolean> => {
    const { controlElement } = await shellActions()
    const element = control ? controlElement(deps.root(), control) : null
    if (!element || !control) return false
    const rect = rectOf(element)
    presence.update(current => ({ ...current, pointer: { agent, ...tipOf(control, rect, element) } }))
    await pause(presenceTiming.glideMs, signal)
    presence.update(current => ({ ...current, ring: { agent, rect: rectOf(element) } }))
    await pause(ringMs, signal)
    return true
  }

  /** Plays the pointer glide and tap ring over a pre-captured rect while an opening surface mounts underneath. */
  const playOverlappedTap = async (agent: UiAgent, control: string, rect: UiRect, signal: AbortSignal): Promise<void> => {
    try {
      presence.update(current => ({ ...current, pointer: { agent, ...tipOf(control, rect) } }))
      await pause(presenceTiming.glideMs, signal)
      presence.update(current => ({ ...current, ring: { agent, rect } }))
      await pause(presenceTiming.ringMs, signal)
    } catch (error) {
      if (!signal.aborted) throw error
    }
  }

  const carryOut = async (call: UiCall, signal: AbortSignal): Promise<unknown> => {
    const control = typeof call.input.control === "string" ? call.input.control : null
    if (call.action === "ui.point") {
      if (control) {
        if (!await show(call.agent, control, signal, 0)) throw new UiActionFailure("unknown_control", `"${control}" is not on screen`)
        presence.update(current => current.ring?.agent.id === call.agent.id ? { ...current, ring: null } : current)
        return { shown: control }
      }
      const x = Number(call.input.x), y = Number(call.input.y)
      if (!Number.isFinite(x) || !Number.isFinite(y)) throw new UiActionFailure("invalid_input", "ui.point needs a control, or x and y")
      presence.update(current => ({ ...current, pointer: { agent: call.agent, x, y } }))
      return { shown: { x, y } }
    }
    if (call.action === "ui.highlight") {
      if (!control) throw new UiActionFailure("invalid_input", "ui.highlight needs a control")
      if (!await show(call.agent, control, signal, presenceTiming.highlightMs)) throw new UiActionFailure("unknown_control", `"${control}" is not on screen`)
      return { highlighted: control }
    }
    // A person-only control keeps its label so an agent can point at it, but only a declared action runs for an agent.
    if (!(await declaredNames()).has(call.action)) throw new UiActionFailure("unknown_action", `"${call.action}" is not an action agents may run on this screen`)
    const { controlElement, runShellUiAction, shellUiControl } = await shellActions()
    if (signal.aborted) throw cancelled()
    const shown = deps.context()?.state
    const targetControl = shellUiControl(call.action, call.input, shown ? activeDesk(shown).focusedWindowId : null)
    if (surfaceOpeningActions.has(call.action)) {
      // Capture the control rect before opening: on phones the dock tile unmounts once the App window opens.
      const element = targetControl ? controlElement(deps.root(), targetControl) : null
      const rect = element && targetControl ? rectOf(element) : null
      const context = deps.context()
      if (!context) throw new UiActionFailure("shell_not_ready", "The shell is still loading; try again in a moment")
      const result = runShellUiAction(context, call.action, call.input)
      deps.onSurfaceOpened?.()
      if (rect && targetControl) await playOverlappedTap(call.agent, targetControl, rect, signal)
      return result
    }
    await show(call.agent, targetControl, signal, presenceTiming.ringMs)
    if (signal.aborted) throw cancelled()
    const context = deps.context()
    if (!context) throw new UiActionFailure("shell_not_ready", "The shell is still loading; try again in a moment")
    return runShellUiAction({ ...context, root: context.root ?? deps.root }, call.action, call.input)
  }

  return {
    declarations: async () => (await import("./shell-ui-catalogue.js")).shellUiDeclarations,
    clearAgent: removeAgent,
    clearKernel(kernelId) {
      for (const [agentId, kernels] of [...agentKernels.entries()]) {
        if (!kernels.delete(kernelId)) continue
        if (kernels.size === 0) removeAgent(agentId)
      }
    },
    isActive: agentId => (active.get(agentId) ?? 0) > 0,
    async run(call, signal) {
      begin(call)
      const onAbort = () => {
        if ((active.get(call.agent.id) ?? 0) <= 1) removeAgent(call.agent.id)
      }
      signal.addEventListener("abort", onAbort, { once: true })
      try {
        return await carryOut(call, signal)
      } finally {
        signal.removeEventListener("abort", onAbort)
        end(call.agent, signal.aborted)
      }
    },
  }
}

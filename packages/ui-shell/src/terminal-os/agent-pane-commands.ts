// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Commands for the active AgentPane in the focused Room window (S3b UI actions).
// Each command runs the pane's or component's own real React handler; no synthetic clicks.
import { useEffect, type RefObject } from "react"

export type AgentPaneCommand =
  | { readonly kind: "retryConnection" }
  | { readonly kind: "scroll"; readonly to: "latest" | "previous_prompt" }
  | { readonly kind: "continueTurn" }
  | { readonly kind: "plan"; readonly action: "copy" | "save" | "implement" }
  | { readonly kind: "subAgents"; readonly open?: boolean }
  | { readonly kind: "offer"; readonly action: "copy" | "dismiss"; readonly notice?: string }
  | { readonly kind: "disclosure"; readonly action: "expand" | "collapse" | "toggle"; readonly target?: string }
  | { readonly kind: "copy"; readonly index?: number }
  | { readonly kind: "imagePreview"; readonly action: "open" | "close" | "previous" | "next" | "toggle_zoom"; readonly index?: number }
  | { readonly kind: "find"; readonly action?: "open" | "close" | "next" | "previous"; readonly query?: string }
  | { readonly kind: "cancelWait"; readonly all?: boolean; readonly taskId?: string; readonly startedAtMs?: number; readonly wakeId?: string }

export interface AgentPaneCommandEnvelope {
  readonly command: AgentPaneCommand
  handled: boolean
  code?: string
  message?: string
  detail?: Readonly<Record<string, unknown>>
  pending?: Promise<void>
}

export type AgentPaneCommandResult =
  | { readonly ok: true; readonly detail?: Readonly<Record<string, unknown>> }
  | { readonly ok: false; readonly code: string; readonly message: string }

const eventName = "agent-pane-command"

/** Dispatches a command to the active AgentPane under `scope` (or carried pane). */
export async function sendAgentPaneCommand(scope: ParentNode | null, command: AgentPaneCommand): Promise<AgentPaneCommandResult> {
  const host = scope?.querySelector<HTMLElement>(".pane-active") ?? scope?.querySelector<HTMLElement>("[data-room-pane]")
  if (!host) return { ok: false, code: "no_agent_pane", message: "No active agent pane in the focused Room window." }
  const detail: AgentPaneCommandEnvelope = { command, handled: false }
  host.dispatchEvent(new (host.ownerDocument.defaultView!.CustomEvent)<AgentPaneCommandEnvelope>(eventName, { detail }))
  if (detail.pending) await detail.pending
  if (!detail.handled) return { ok: false, code: detail.code ?? "not_applicable", message: detail.message ?? `No target in the active agent pane for ${command.kind}.` }
  if (detail.code) return { ok: false, code: detail.code, message: detail.message ?? detail.code }
  return { ok: true, ...(detail.detail ? { detail: detail.detail } : {}) }
}

/** Listens for agent-pane commands on an ancestor `.agent-pane` element (from inside AgentPane or any child component). */
export function useAgentPaneCommands(ref: RefObject<HTMLElement | null>, run: (envelope: AgentPaneCommandEnvelope) => void): void {
  useEffect(() => {
    const node = ref.current
    const host = node?.closest<HTMLElement>("[data-room-pane], [data-sub-agent-pane], [data-carried-agent]") ?? node
    if (!host) return
    const listener = (event: Event) => run((event as CustomEvent<AgentPaneCommandEnvelope>).detail)
    host.addEventListener(eventName, listener)
    return () => host.removeEventListener(eventName, listener)
  })
}

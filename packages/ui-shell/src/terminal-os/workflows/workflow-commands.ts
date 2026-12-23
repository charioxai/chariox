// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Commands for Workflow windows, New Workflow canvas, and Room Workflows views (Slice S4 UI actions).
// Each command invokes the component's or controller's own real React handler; zero synthetic clicks.
import { useEffect, type RefObject } from "react"

export type WorkflowSurfaceName = "canvas" | "runs" | "live" | "code"
export type WorkflowInspectorTarget = "none" | "workflow" | "node" | "node_extensions" | "edge" | "endpoint" | "exit"
export type WorkflowInspectorTab = "configuration" | "traces"
export type WorkflowHandleSide = "top" | "right" | "bottom" | "left"

export type WorkflowCommand =
  | { readonly kind: "chooseRoom"; readonly kernelId?: string; readonly roomId?: string; readonly newRoom?: boolean }
  | { readonly kind: "selectWorkflow"; readonly workflow: string }
  | { readonly kind: "surface"; readonly surface: WorkflowSurfaceName }
  | { readonly kind: "logs"; readonly open?: boolean }
  | { readonly kind: "inspect"; readonly target: WorkflowInspectorTarget; readonly id?: string; readonly tab?: WorkflowInspectorTab }
  | { readonly kind: "run"; readonly action: "start" | "pause" | "resume" | "stop"; readonly endpoint?: string; readonly prompt?: string; readonly queue?: string; readonly runId?: string }
  | { readonly kind: "configure"; readonly prompt?: string; readonly flushAgentContextBeforeRun?: boolean }
  | { readonly kind: "responsible"; readonly target: { readonly kind: "person" } | { readonly kind: "agent"; readonly kernel_id: string; readonly room_id: string; readonly agent_id: string } }
  | {
      readonly kind: "node"
      readonly action: "add" | "update" | "delete"
      readonly agent?: string
      readonly node?: string
      readonly label?: string | null
      readonly instructions?: string | null
      readonly maxTurns?: number | null
      readonly canCompleteWorkflowRun?: boolean
      readonly canEmitIntermediateRunOutput?: boolean
      readonly waitForAllInputs?: boolean
    }
  | { readonly kind: "nodeSteer"; readonly action: "steer" | "stop" | "clear_attachments"; readonly node: string; readonly prompt?: string }
  | {
      readonly kind: "edge"
      readonly action: "add" | "update" | "delete"
      readonly edge?: string
      readonly fromNode?: string
      readonly toNode?: string
      readonly sourceSide?: WorkflowHandleSide
      readonly targetSide?: WorkflowHandleSide
      readonly validationPolicy?: "warn" | "halt" | null
    }
  | {
      readonly kind: "endpoint"
      readonly action: "add" | "update" | "delete" | "select_queue"
      readonly node?: string
      readonly endpoint?: string
      readonly alias?: string | null
      readonly queue?: string
    }
  | {
      readonly kind: "queue"
      readonly action: "refresh" | "create" | "update" | "clear" | "delete"
      readonly queue?: string
      readonly alias?: string
      readonly priority?: number
      readonly enabled?: boolean
    }
  | {
      readonly kind: "schema"
      readonly action: "assign" | "create" | "update" | "delete" | "test"
      readonly scope?: "final_output" | "intermediate_output" | "handoff"
      readonly targetId?: string
      readonly schemaId?: string | null
      readonly name?: string
      readonly description?: string | null
      readonly schemaJson?: string
    }
  | {
      readonly kind: "schedule"
      readonly action: "create" | "preview" | "enable" | "disable" | "delete"
      readonly endpoint?: string
      readonly schedule?: string
      readonly queue?: string
      readonly mode?: string
      readonly cron?: string
      readonly timezone?: string
      readonly time?: string
      readonly weekdays?: readonly string[]
      readonly monthDay?: string
      readonly intervalValue?: string
      readonly intervalUnit?: "minutes" | "hours"
      readonly overlap?: "skip" | "queue"
      readonly maxRuns?: number | null
      readonly prompt?: string
    }
  | {
      readonly kind: "publication"
      readonly action: "create" | "start" | "stop" | "disable"
      readonly endpoint?: string
      readonly queue?: string
      readonly publication?: string
      readonly name?: string
      readonly route?: string
      readonly method?: "GET" | "POST" | "GET_POST"
      readonly parser?: "path_template" | "json" | "query_params" | "webhook"
      readonly mode?: "async" | "sync"
      readonly inputSchema?: string
      readonly traceExposure?: string
      readonly syncTimeoutMs?: number
      readonly pollMs?: number
    }
  | {
      readonly kind: "notification"
      readonly action: "subscribe" | "unsubscribe" | "set_exit_enabled"
      readonly endpoint?: string
      readonly queue?: string
      readonly sourceId?: string
      readonly installationId?: string
      readonly eventName?: string
      readonly bindingId?: string
      readonly node?: string
      readonly enabled?: boolean
    }
  | { readonly kind: "code"; readonly action: "rebuild" | "update" | "copy" | "download" }

export interface WorkflowCommandEnvelope {
  readonly command: WorkflowCommand
  handled: boolean
  code?: string
  message?: string
  detail?: Readonly<Record<string, unknown>>
  pending?: Promise<void>
}

export type WorkflowCommandResult =
  | { readonly ok: true; readonly detail?: Readonly<Record<string, unknown>> }
  | { readonly ok: false; readonly code: string; readonly message: string }

const eventName = "workflow-command"

function hostSelector(command: WorkflowCommand): string {
  if (command.kind === "chooseRoom") return "[data-new-workflow-canvas]"
  if (command.kind === "selectWorkflow") return "[data-room-workflow-rows]"
  return "[data-workflow-workbench]"
}

/** Dispatches a command to the active workflow host under `scope`. */
export async function sendWorkflowCommand(scope: ParentNode | null, command: WorkflowCommand): Promise<WorkflowCommandResult> {
  const host = scope?.querySelector<HTMLElement>(hostSelector(command)) ?? null
  if (!host) {
    const code = command.kind === "chooseRoom" ? "no_new_workflow_canvas" : command.kind === "selectWorkflow" ? "no_workflow_list" : "no_workflow_workbench"
    const message = command.kind === "chooseRoom"
      ? "No empty New Workflow canvas is open in the target window."
      : command.kind === "selectWorkflow"
        ? "The Room's Workflows list is not visible in the target window; open the Workflows view first."
        : "No Workflow workbench is open in the target window; open a workflow first."
    return { ok: false, code, message }
  }
  const detail: WorkflowCommandEnvelope = { command, handled: false }
  const CustomEventCtor = host.ownerDocument.defaultView?.CustomEvent ?? globalThis.CustomEvent
  host.dispatchEvent(new CustomEventCtor<WorkflowCommandEnvelope>(eventName, { detail }))
  if (detail.pending) await detail.pending
  if (!detail.handled) return { ok: false, code: detail.code ?? "not_applicable", message: detail.message ?? `No workflow control in this window can handle ${command.kind}.` }
  if (detail.code) return { ok: false, code: detail.code, message: detail.message ?? detail.code }
  return { ok: true, ...(detail.detail ? { detail: detail.detail } : {}) }
}

/** Listens for workflow commands on the enclosing workflow host element. */
export function useWorkflowCommands(ref: RefObject<HTMLElement | null>, run: (envelope: WorkflowCommandEnvelope) => void): void {
  useEffect(() => {
    const node = ref.current
    const host = node?.closest<HTMLElement>("[data-workflow-workbench], [data-new-workflow-canvas], [data-room-workflow-rows]") ?? node
    if (!host) return
    const listener = (event: Event) => run((event as CustomEvent<WorkflowCommandEnvelope>).detail)
    host.addEventListener(eventName, listener)
    return () => host.removeEventListener(eventName, listener)
  })
}

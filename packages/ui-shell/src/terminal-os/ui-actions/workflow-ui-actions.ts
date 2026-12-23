// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Slice S4 (Workflows) UI action handlers and control resolver.
// Loaded lazily with the UI surface chunk; delegates live workbench/canvas commands via CustomEvent bus
// (`workflow-commands.ts`) and headless workflow RPCs via `packages/terminal-domain/src/data/workflow-ui-actions.ts`.
import type { KernelId, OutlineKernel, OutlineRoom, ResponsibleTarget } from "@chariox/terminal-domain"
import { UiActionFailure } from "@chariox/terminal-domain/dist/ui-surface/ui-surface-hub.js"
import { setWorkflowResponsible } from "@chariox/terminal-domain/dist/data/workflow-ui-actions.js"
import { activeDesk, activeTabForFrame, focusWindow, switchDesk, type ShellState, type WindowFrame } from "@chariox/terminal-os-model"

import type { ShellUiContext } from "./shell-ui-actions.js"
import type { WorkflowCommand, WorkflowCommandResult, WorkflowHandleSide, WorkflowInspectorTab, WorkflowInspectorTarget, WorkflowSurfaceName } from "../workflows/workflow-commands.js"

export type WorkflowUiContext = ShellUiContext & {
  /** Runs a command on the target (or focused) Workflow window, New Workflow canvas, or Room Workflows view. */
  readonly workflowCommand?: (command: WorkflowCommand, windowId?: string) => Promise<WorkflowCommandResult>
}

type Input = Readonly<Record<string, unknown>>
type Value = Readonly<Record<string, unknown>>

const text = (input: Input, key: string): string | undefined => typeof input[key] === "string" ? input[key] as string : undefined
const required = (input: Input, key: string): string => text(input, key) ?? fail("invalid_input", `${key} is required`)
const texts = (input: Input, key: string): readonly string[] | undefined => Array.isArray(input[key]) ? (input[key] as unknown[]).filter((each): each is string => typeof each === "string") : undefined
const same = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase()
const listed = (names: readonly string[]) => names.length === 0 ? "none" : names.map(name => `"${name}"`).join(", ")

function fail(code: string, message: string): never {
  throw new UiActionFailure(code, message)
}

function kernelNamed(context: WorkflowUiContext, machine: string | undefined): OutlineKernel {
  if (machine === undefined) return context.currentKernel ?? fail("machine_not_found", "No machine is open in this shell")
  return context.outline.find(kernel => kernel.id === machine) ?? context.outline.find(kernel => same(kernel.name, machine))
    ?? fail("machine_not_found", `No machine "${machine}". Machines: ${listed(context.outline.map(kernel => kernel.name))}`)
}

function roomNamed(context: WorkflowUiContext, machine: string | undefined, room: string): { readonly kernel: OutlineKernel; readonly entry: OutlineRoom } {
  const kernels = machine === undefined ? context.outline : [kernelNamed(context, machine)]
  const all = kernels.flatMap(kernel => kernel.projects.flatMap(project => project.rooms.map(entry => ({ kernel, entry }))))
  const byId = all.filter(found => found.entry.room.id === room)
  const matches = byId.length > 0 ? byId : all.filter(found => same(found.entry.room.title, room))
  if (matches.length === 1) return matches[0]!
  if (matches.length === 0) fail("room_not_found", `No Room "${room}"${machine ? ` on ${kernels[0]!.name}` : ""}`)
  return fail("ambiguous_room", `Several Rooms are called "${room}": on ${listed(matches.map(found => found.kernel.name))}. Name the machine.`)
}

function agentNamed(entry: OutlineRoom, wanted: string): { readonly id: string; readonly name: string } {
  const byId = entry.agents.filter(candidate => candidate.id === wanted || candidate.agentRef === wanted)
  const matches = byId.length > 0 ? byId : entry.agents.filter(candidate => same(candidate.name, wanted))
  if (matches.length === 1) return { id: matches[0]!.id, name: matches[0]!.name }
  if (matches.length === 0) fail("agent_not_found", `No agent "${wanted}" in Room "${entry.room.title}". Agents: ${listed(entry.agents.map(candidate => candidate.name))}`)
  return fail("ambiguous_agent", `Several agents in Room "${entry.room.title}" are called "${wanted}"; name one by id`)
}

function windowNamed(state: ShellState, windowId: string): { readonly deskId: string; readonly frame: WindowFrame } {
  for (const desk of state.desks) {
    const frame = desk.windows.find(candidate => candidate.id === windowId)
    if (frame) return { deskId: desk.id, frame }
  }
  return fail("window_not_found", `No window "${windowId}"; ui_state lists the open windows`)
}

const isWorkflowCapableFrame = (frame: WindowFrame) => ["room", "workflow"].includes(String(activeTabForFrame(frame).kind))

function targetWindow(context: WorkflowUiContext, input: Input): { readonly frame: WindowFrame; readonly prepare: (state: ShellState) => ShellState } {
  const named = text(input, "window")
  if (named !== undefined) {
    const { deskId, frame } = windowNamed(context.state, named)
    return { frame, prepare: state => focusWindow(switchDesk(state, deskId), frame.id) }
  }
  const desk = activeDesk(context.state)
  const frame = desk.windows.find(candidate => candidate.id === desk.focusedWindowId)
  return frame ? { frame, prepare: state => state } : fail("no_focused_window", "No window is focused; focus a Workflow or Room window first")
}

async function dispatchWorkflow(context: WorkflowUiContext, input: Input, command: WorkflowCommand): Promise<Value> {
  const { frame, prepare } = targetWindow(context, input)
  if (!isWorkflowCapableFrame(frame)) fail("not_a_workflow_window", `Window "${frame.id}" is not a Workflow or Room window; focus one first`)
  context.change(prepare)
  if (!context.workflowCommand) fail("workflow_command_unavailable", "Workflow UI actions are unavailable in this shell")
  const result = await context.workflowCommand(command, frame.id)
  if (!result.ok) fail(result.code, result.message)
  return { window: frame.id, ...(result.detail ?? { kind: command.kind }) }
}

const workflowUiActionNames = new Set([
  "workflow.choose_room",
  "workflow.select",
  "workflow.surface",
  "workflow.logs",
  "workflow.inspect",
  "workflow.run",
  "workflow.configure",
  "workflow.responsible",
  "workflow.node",
  "workflow.node_steer",
  "workflow.edge",
  "workflow.endpoint",
  "workflow.queue",
  "workflow.schema",
  "workflow.schedule",
  "workflow.publication",
  "workflow.notification",
  "workflow.code",
])

/** Runs an S4 Workflows UI action, or returns null when `action` does not belong to S4. */
export async function runWorkflowUiAction(context: WorkflowUiContext, action: string, input: Input): Promise<Value | null> {
  if (!workflowUiActionNames.has(action)) return null
  switch (action) {
    case "workflow.choose_room": {
      if (input.new_room === true) return dispatchWorkflow(context, input, { kind: "chooseRoom", newRoom: true })
      const roomArg = text(input, "room")
      if (!roomArg) fail("invalid_input", "Provide room or set new_room to true")
      const { kernel, entry } = roomNamed(context, text(input, "machine"), roomArg)
      return dispatchWorkflow(context, input, { kind: "chooseRoom", kernelId: kernel.id, roomId: entry.room.id })
    }
    case "workflow.select": {
      return dispatchWorkflow(context, input, { kind: "selectWorkflow", workflow: required(input, "workflow") })
    }
    case "workflow.surface": {
      const surface = required(input, "surface") as WorkflowSurfaceName
      return dispatchWorkflow(context, input, { kind: "surface", surface })
    }
    case "workflow.logs": {
      return dispatchWorkflow(context, input, { kind: "logs", ...(typeof input.open === "boolean" ? { open: input.open } : {}) })
    }
    case "workflow.inspect": {
      const target = required(input, "target") as WorkflowInspectorTarget
      const id = text(input, "id")
      const tab = text(input, "tab") as WorkflowInspectorTab | undefined
      if (target !== "none" && target !== "workflow" && !id) fail("invalid_input", `id is required when target is "${target}"`)
      return dispatchWorkflow(context, input, { kind: "inspect", target, ...(id ? { id } : {}), ...(tab ? { tab } : {}) })
    }
    case "workflow.run": {
      const runAction = required(input, "action") as "start" | "pause" | "resume" | "stop"
      return dispatchWorkflow(context, input, {
        kind: "run",
        action: runAction,
        ...(text(input, "endpoint") ? { endpoint: text(input, "endpoint")! } : {}),
        ...(text(input, "prompt") !== undefined ? { prompt: text(input, "prompt")! } : {}),
        ...(text(input, "queue") ? { queue: text(input, "queue")! } : {}),
        ...(text(input, "run_id") ? { runId: text(input, "run_id")! } : {}),
      })
    }
    case "workflow.configure": {
      const prompt = text(input, "prompt")
      const flush = typeof input.flush_agent_context_before_run === "boolean" ? input.flush_agent_context_before_run : undefined
      if (prompt === undefined && flush === undefined) fail("invalid_input", "Provide prompt or flush_agent_context_before_run")
      return dispatchWorkflow(context, input, {
        kind: "configure",
        ...(prompt !== undefined ? { prompt } : {}),
        ...(flush !== undefined ? { flushAgentContextBeforeRun: flush } : {}),
      })
    }
    case "workflow.responsible": {
      const targetKind = required(input, "target")
      let target: ResponsibleTarget
      if (targetKind === "person") {
        target = { kind: "person" }
      } else if (targetKind === "agent") {
        const targetRoomArg = required(input, "target_room")
        const targetAgentArg = required(input, "target_agent")
        const { kernel: targetKernel, entry: targetRoom } = roomNamed(context, text(input, "target_machine"), targetRoomArg)
        const targetAgent = agentNamed(targetRoom, targetAgentArg)
        target = { kind: "agent", kernel_id: targetKernel.id as KernelId, room_id: targetRoom.room.id, agent_id: targetAgent.id }
      } else {
        fail("invalid_input", "target must be \"person\" or \"agent\"")
      }
      const explicitRoom = text(input, "room")
      const explicitWorkflow = text(input, "workflow")
      if (explicitRoom && explicitWorkflow) {
        const { kernel, entry } = roomNamed(context, text(input, "machine"), explicitRoom)
        const wf = entry.workflows.find(candidate => candidate.id === explicitWorkflow || same(candidate.name, explicitWorkflow))
        const workflowId = wf?.id ?? explicitWorkflow
        if (context.navigator.workflows?.setResponsible) {
          try {
            await context.navigator.workflows.setResponsible({ kernelId: kernel.id, sessionId: entry.room.id }, workflowId, target)
            return { room: entry.room.title, workflow: workflowId, responsible: target.kind }
          } catch (error) {
            fail("workflow_responsible_failed", error instanceof Error ? error.message : String(error))
          }
        }
        const outcome = await setWorkflowResponsible(context.navigator, kernel.id, entry.room.id, workflowId, target)
        if (!outcome.ok) fail(outcome.code, outcome.reason)
        return { room: entry.room.title, workflow: workflowId, responsible: target.kind }
      }
      return dispatchWorkflow(context, input, { kind: "responsible", target })
    }
    case "workflow.node": {
      const nodeAction = required(input, "action") as "add" | "update" | "delete"
      if (nodeAction !== "add" && !text(input, "node")) fail("invalid_input", `node is required when action is "${nodeAction}"`)
      const maxTurns = input.max_turns === null || input.max_turns === 0 ? null : typeof input.max_turns === "number" ? input.max_turns : undefined
      return dispatchWorkflow(context, input, {
        kind: "node",
        action: nodeAction,
        ...(text(input, "agent") ? { agent: text(input, "agent")! } : {}),
        ...(text(input, "node") ? { node: text(input, "node")! } : {}),
        ...(input.label === null ? { label: null } : text(input, "label") !== undefined ? { label: text(input, "label")! } : {}),
        ...(input.instructions === null ? { instructions: null } : text(input, "instructions") !== undefined ? { instructions: text(input, "instructions")! } : {}),
        ...(maxTurns !== undefined ? { maxTurns } : {}),
        ...(typeof input.can_complete_workflow_run === "boolean" ? { canCompleteWorkflowRun: input.can_complete_workflow_run } : {}),
        ...(typeof input.can_emit_intermediate_run_output === "boolean" ? { canEmitIntermediateRunOutput: input.can_emit_intermediate_run_output } : {}),
        ...(typeof input.wait_for_all_inputs === "boolean" ? { waitForAllInputs: input.wait_for_all_inputs } : {}),
      })
    }
    case "workflow.node_steer": {
      const steerAction = required(input, "action") as "steer" | "stop" | "clear_attachments"
      const node = required(input, "node")
      const prompt = text(input, "prompt")
      if (steerAction === "steer" && (!prompt || !prompt.trim())) fail("invalid_input", "prompt is required when action is \"steer\"")
      return dispatchWorkflow(context, input, { kind: "nodeSteer", action: steerAction, node, ...(prompt !== undefined ? { prompt } : {}) })
    }
    case "workflow.edge": {
      const edgeAction = required(input, "action") as "add" | "update" | "delete"
      if (edgeAction === "add" && (!text(input, "from_node") || !text(input, "to_node"))) fail("invalid_input", "from_node and to_node are required when action is \"add\"")
      if (edgeAction !== "add" && !text(input, "edge")) fail("invalid_input", `edge is required when action is "${edgeAction}"`)
      const policyArg = text(input, "validation_policy")
      const validationPolicy = policyArg === "none" ? null : (policyArg as "warn" | "halt" | undefined)
      return dispatchWorkflow(context, input, {
        kind: "edge",
        action: edgeAction,
        ...(text(input, "edge") ? { edge: text(input, "edge")! } : {}),
        ...(text(input, "from_node") ? { fromNode: text(input, "from_node")! } : {}),
        ...(text(input, "to_node") ? { toNode: text(input, "to_node")! } : {}),
        ...(text(input, "source_side") ? { sourceSide: text(input, "source_side") as WorkflowHandleSide } : {}),
        ...(text(input, "target_side") ? { targetSide: text(input, "target_side") as WorkflowHandleSide } : {}),
        ...(validationPolicy !== undefined ? { validationPolicy } : {}),
      })
    }
    case "workflow.endpoint": {
      const epAction = required(input, "action") as "add" | "update" | "delete" | "select_queue"
      if (epAction === "add" && !text(input, "node")) fail("invalid_input", "node is required when action is \"add\"")
      if (epAction !== "add" && !text(input, "endpoint")) fail("invalid_input", `endpoint is required when action is "${epAction}"`)
      if (epAction === "select_queue" && !text(input, "queue")) fail("invalid_input", "queue is required when action is \"select_queue\"")
      return dispatchWorkflow(context, input, {
        kind: "endpoint",
        action: epAction,
        ...(text(input, "node") ? { node: text(input, "node")! } : {}),
        ...(text(input, "endpoint") ? { endpoint: text(input, "endpoint")! } : {}),
        ...(input.alias === null ? { alias: null } : text(input, "alias") !== undefined ? { alias: text(input, "alias")! } : {}),
        ...(text(input, "queue") ? { queue: text(input, "queue")! } : {}),
      })
    }
    case "workflow.queue": {
      const queueAction = required(input, "action") as "refresh" | "create" | "update" | "clear" | "delete"
      if (queueAction === "create" && !text(input, "alias")) fail("invalid_input", "alias is required when action is \"create\"")
      if (["update", "clear", "delete"].includes(queueAction) && !text(input, "queue")) fail("invalid_input", `queue is required when action is "${queueAction}"`)
      return dispatchWorkflow(context, input, {
        kind: "queue",
        action: queueAction,
        ...(text(input, "queue") ? { queue: text(input, "queue")! } : {}),
        ...(text(input, "alias") ? { alias: text(input, "alias")! } : {}),
        ...(typeof input.priority === "number" ? { priority: input.priority } : {}),
        ...(typeof input.enabled === "boolean" ? { enabled: input.enabled } : {}),
      })
    }
    case "workflow.schema": {
      const schemaAction = required(input, "action") as "assign" | "create" | "update" | "delete" | "test"
      const schemaIdRaw = text(input, "schema_id")
      const schemaId = schemaIdRaw === "none" ? null : schemaIdRaw
      return dispatchWorkflow(context, input, {
        kind: "schema",
        action: schemaAction,
        ...(text(input, "scope") ? { scope: text(input, "scope") as "final_output" | "intermediate_output" | "handoff" } : {}),
        ...(text(input, "target_id") ? { targetId: text(input, "target_id")! } : {}),
        ...(schemaId !== undefined ? { schemaId } : {}),
        ...(text(input, "name") ? { name: text(input, "name")! } : {}),
        ...(input.description === null ? { description: null } : text(input, "description") !== undefined ? { description: text(input, "description")! } : {}),
        ...(text(input, "schema_json") !== undefined ? { schemaJson: text(input, "schema_json")! } : {}),
      })
    }
    case "workflow.schedule": {
      const schedAction = required(input, "action") as "create" | "preview" | "enable" | "disable" | "delete"
      if (["enable", "disable", "delete"].includes(schedAction) && !text(input, "schedule")) fail("invalid_input", `schedule is required when action is "${schedAction}"`)
      const maxRuns = input.max_runs === null || input.max_runs === 0 ? null : typeof input.max_runs === "number" ? input.max_runs : undefined
      return dispatchWorkflow(context, input, {
        kind: "schedule",
        action: schedAction,
        ...(text(input, "endpoint") ? { endpoint: text(input, "endpoint")! } : {}),
        ...(text(input, "schedule") ? { schedule: text(input, "schedule")! } : {}),
        ...(text(input, "queue") ? { queue: text(input, "queue")! } : {}),
        ...(text(input, "mode") ? { mode: text(input, "mode")! } : {}),
        ...(text(input, "cron") ? { cron: text(input, "cron")! } : {}),
        ...(text(input, "timezone") ? { timezone: text(input, "timezone")! } : {}),
        ...(text(input, "time") ? { time: text(input, "time")! } : {}),
        ...(texts(input, "weekdays") ? { weekdays: texts(input, "weekdays")! } : {}),
        ...(text(input, "month_day") ? { monthDay: text(input, "month_day")! } : {}),
        ...(text(input, "interval_value") ? { intervalValue: text(input, "interval_value")! } : {}),
        ...(text(input, "interval_unit") ? { intervalUnit: text(input, "interval_unit") as "minutes" | "hours" } : {}),
        ...(text(input, "overlap") ? { overlap: text(input, "overlap") as "skip" | "queue" } : {}),
        ...(maxRuns !== undefined ? { maxRuns } : {}),
        ...(text(input, "prompt") !== undefined ? { prompt: text(input, "prompt")! } : {}),
      })
    }
    case "workflow.publication": {
      const pubAction = required(input, "action") as "create" | "start" | "stop" | "disable"
      if (pubAction !== "create" && !text(input, "publication")) fail("invalid_input", `publication is required when action is "${pubAction}"`)
      return dispatchWorkflow(context, input, {
        kind: "publication",
        action: pubAction,
        ...(text(input, "endpoint") ? { endpoint: text(input, "endpoint")! } : {}),
        ...(text(input, "queue") ? { queue: text(input, "queue")! } : {}),
        ...(text(input, "publication") ? { publication: text(input, "publication")! } : {}),
        ...(text(input, "name") ? { name: text(input, "name")! } : {}),
        ...(text(input, "route") ? { route: text(input, "route")! } : {}),
        ...(text(input, "method") ? { method: text(input, "method") as "GET" | "POST" | "GET_POST" } : {}),
        ...(text(input, "parser") ? { parser: text(input, "parser") as "path_template" | "json" | "query_params" | "webhook" } : {}),
        ...(text(input, "mode") ? { mode: text(input, "mode") as "async" | "sync" } : {}),
        ...(text(input, "input_schema") !== undefined ? { inputSchema: text(input, "input_schema")! } : {}),
        ...(text(input, "trace_exposure") !== undefined ? { traceExposure: text(input, "trace_exposure")! } : {}),
        ...(typeof input.sync_timeout_ms === "number" ? { syncTimeoutMs: input.sync_timeout_ms } : {}),
        ...(typeof input.poll_ms === "number" ? { pollMs: input.poll_ms } : {}),
      })
    }
    case "workflow.notification": {
      const notifAction = required(input, "action") as "subscribe" | "unsubscribe" | "set_exit_enabled"
      if (notifAction === "set_exit_enabled" && (!text(input, "node") || typeof input.enabled !== "boolean")) {
        fail("invalid_input", "node and enabled are required when action is \"set_exit_enabled\"")
      }
      return dispatchWorkflow(context, input, {
        kind: "notification",
        action: notifAction,
        ...(text(input, "endpoint") ? { endpoint: text(input, "endpoint")! } : {}),
        ...(text(input, "queue") ? { queue: text(input, "queue")! } : {}),
        ...(text(input, "source_id") ? { sourceId: text(input, "source_id")! } : {}),
        ...(text(input, "installation_id") ? { installationId: text(input, "installation_id")! } : {}),
        ...(text(input, "event_name") ? { eventName: text(input, "event_name")! } : {}),
        ...(text(input, "binding_id") ? { bindingId: text(input, "binding_id")! } : {}),
        ...(text(input, "node") ? { node: text(input, "node")! } : {}),
        ...(typeof input.enabled === "boolean" ? { enabled: input.enabled } : {}),
      })
    }
    case "workflow.code": {
      const codeAction = required(input, "action") as "rebuild" | "update" | "copy" | "download"
      return dispatchWorkflow(context, input, { kind: "code", action: codeAction })
    }
    default:
      return null
  }
}

/** Returns the pointer/ring control id for an S4 workflow action, or null when `action` does not belong to S4. */
export function workflowUiControl(action: string, input: Input, focusedWindowId: string | null = null): string | null {
  if (!workflowUiActionNames.has(action)) return null
  const id = text(input, "window") ?? focusedWindowId
  return id ? `window:${id}` : "dock:workflows"
}

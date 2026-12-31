// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Kernel RPC helpers for S4 workflow UI actions.
// Deep-imported only by the lazy UI-surface chunk so first-load bundle bytes stay unchanged
// and views never call navigator.requestKernel directly.
import {
  cancelWorkflowRunRequest,
  disableWorkflowPublicationRequest,
  invokeWorkflowEndpointRequest,
  pauseWorkflowRunRequest,
  removeWorkflowScheduleRequest,
  resumeWorkflowRunRequest,
  setWorkflowResponsibleRequest,
  setWorkflowScheduleEnabledRequest,
} from "@chariox/kernel-transport/workflow-requests"
import type { KernelId, Navigator, ResponsibleTarget } from "../index.js"

export type WorkflowActionOutcome =
  | { readonly ok: true; readonly detail?: Readonly<Record<string, unknown>> }
  | { readonly ok: false; readonly code: string; readonly reason: string }

/** Sets who is responsible for a workflow's runs (the person or an agent), as ResponsibleSection does. */
export async function setWorkflowResponsible(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  sessionId: string,
  workflowRef: string,
  responsible: ResponsibleTarget,
): Promise<WorkflowActionOutcome> {
  try {
    const reply = await navigator.requestKernel(kernelId, setWorkflowResponsibleRequest(sessionId, workflowRef, responsible))
    if (!("WorkflowResponsibleSet" in reply)) {
      return { ok: false, code: "workflow_responsible_failed", reason: "The kernel did not confirm changing workflow responsibility." }
    }
    return { ok: true, detail: { workflow: workflowRef, responsible: responsible.kind } }
  } catch (error) {
    return { ok: false, code: "workflow_responsible_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}

/** Starts, pauses, resumes, or cancels a workflow run directly on the kernel when no workbench window is targeted. */
export async function controlWorkflowRun(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  sessionId: string,
  action: "start" | "pause" | "resume" | "stop",
  options: {
    readonly workflowRef?: string
    readonly endpointRef?: string
    readonly prompt?: string
    readonly queueRef?: string
    readonly runId?: string
  },
): Promise<WorkflowActionOutcome> {
  try {
    const request = action === "start"
      ? invokeWorkflowEndpointRequest(sessionId, options.workflowRef ?? "", options.endpointRef ?? "", options.prompt ?? null, options.queueRef ?? null)
      : action === "pause"
        ? pauseWorkflowRunRequest(sessionId, options.runId ?? "")
        : action === "resume"
          ? resumeWorkflowRunRequest(sessionId, options.runId ?? "")
          : cancelWorkflowRunRequest(sessionId, options.runId ?? "")
    const reply = await navigator.requestKernel(kernelId, request)
    if ("Error" in reply) {
      return { ok: false, code: "workflow_run_failed", reason: "The kernel refused the workflow run control request." }
    }
    return { ok: true, detail: { action, ...(options.runId ? { run_id: options.runId } : {}) } }
  } catch (error) {
    return { ok: false, code: "workflow_run_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}

/** Enables, disables, or removes a workflow schedule directly on the kernel. */
export async function changeWorkflowSchedule(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  sessionId: string,
  scheduleRef: string,
  action: "enable" | "disable" | "delete",
): Promise<WorkflowActionOutcome> {
  try {
    const request = action === "delete"
      ? removeWorkflowScheduleRequest(sessionId, scheduleRef)
      : setWorkflowScheduleEnabledRequest(sessionId, scheduleRef, action === "enable")
    const reply = await navigator.requestKernel(kernelId, request)
    if ("Error" in reply) {
      return { ok: false, code: "workflow_schedule_failed", reason: "The kernel refused the workflow schedule change." }
    }
    return { ok: true, detail: { schedule: scheduleRef, action } }
  } catch (error) {
    return { ok: false, code: "workflow_schedule_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}

/** Disables a workflow publication directly on the kernel. */
export async function disableWorkflowPublication(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  sessionId: string,
  publicationRef: string,
): Promise<WorkflowActionOutcome> {
  try {
    const reply = await navigator.requestKernel(kernelId, disableWorkflowPublicationRequest(sessionId, publicationRef))
    if ("Error" in reply) {
      return { ok: false, code: "workflow_publication_failed", reason: "The kernel refused disabling the workflow publication." }
    }
    return { ok: true, detail: { publication: publicationRef, disabled: true } }
  } catch (error) {
    return { ok: false, code: "workflow_publication_failed", reason: error instanceof Error ? error.message : String(error) }
  }
}

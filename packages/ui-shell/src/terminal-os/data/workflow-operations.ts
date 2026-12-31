// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Semantic workflow commands executed through WorkflowSession so workflow views never construct or dispatch raw kernel RPC requests directly.
import { registerWorkflowNotificationSourceRequest } from "@chariox/kernel-client/notifications"
import { type WorkflowScheduleOverlapPolicy, type WorkflowScheduleTrigger } from "@chariox/terminal-domain"
import { cancelWorkflowRunRequest, clearWorkflowPromptQueueRequest, createWorkflowPromptQueueRequest, createWorkflowPublicationRequest, createWorkflowScheduleRequest, disableWorkflowPublicationRequest, invokeWorkflowEndpointRequest, pauseWorkflowRunRequest, previewWorkflowScheduleRequest, rebuildWorkflowCodeSourceRequest, removeWorkflowPromptQueueRequest, removeWorkflowScheduleRequest, resumeWorkflowRunRequest, setWorkflowScheduleEnabledRequest, updateWorkflowCodeSourceFromWorkflowRequest, updateWorkflowPromptQueueRequest } from "@chariox/terminal-domain/workflows"
import type { WorkflowSession } from "./workflow-session.js"

export type WorkflowPublicationCreateOptions = Parameters<typeof createWorkflowPublicationRequest>[3]
export type WorkflowPromptQueuePatch = Parameters<typeof updateWorkflowPromptQueueRequest>[3]

export function workflowOperations(controller: WorkflowSession, roomId: string) {
  return {
    invokeEndpoint: (workflowId: string, endpointId: string, prompt?: string | null, queueRef?: string | null) =>
      controller.request(invokeWorkflowEndpointRequest(roomId, workflowId, endpointId, prompt, queueRef)),
    pauseRun: (runId: string) => controller.request(pauseWorkflowRunRequest(roomId, runId)),
    resumeRun: (runId: string) => controller.request(resumeWorkflowRunRequest(roomId, runId)),
    cancelRun: (runId: string) => controller.request(cancelWorkflowRunRequest(roomId, runId)),
    createPromptQueue: (workflowId: string, alias: string, priority: number) =>
      controller.request(createWorkflowPromptQueueRequest(roomId, workflowId, alias, priority)),
    clearPromptQueue: (workflowId: string, queueId: string) =>
      controller.request(clearWorkflowPromptQueueRequest(roomId, workflowId, queueId)),
    removePromptQueue: (workflowId: string, queueId: string) =>
      controller.request(removeWorkflowPromptQueueRequest(roomId, workflowId, queueId)),
    updatePromptQueue: (workflowId: string, queueId: string, patch: WorkflowPromptQueuePatch) =>
      controller.request(updateWorkflowPromptQueueRequest(roomId, workflowId, queueId, patch)),
    createSchedule: (
      workflowId: string,
      endpointId: string,
      trigger: WorkflowScheduleTrigger,
      prompt: string,
      overlap: WorkflowScheduleOverlapPolicy,
      maxRuns: number | null | undefined,
      queueRef: string | null,
    ) => controller.request(createWorkflowScheduleRequest(roomId, workflowId, endpointId, trigger, prompt, overlap, maxRuns, queueRef)),
    setScheduleEnabled: (scheduleId: string, enabled: boolean) =>
      controller.request(setWorkflowScheduleEnabledRequest(roomId, scheduleId, enabled)),
    removeSchedule: (scheduleId: string) =>
      controller.request(removeWorkflowScheduleRequest(roomId, scheduleId)),
    previewSchedule: (trigger: WorkflowScheduleTrigger, startAtMs: number | null, count: number) =>
      controller.request(previewWorkflowScheduleRequest(trigger, startAtMs, count)),
    createPublication: (workflowId: string, endpointId: string, options: WorkflowPublicationCreateOptions) =>
      controller.request(createWorkflowPublicationRequest(roomId, workflowId, endpointId, options)),
    disablePublication: (publicationId: string) =>
      controller.request(disableWorkflowPublicationRequest(roomId, publicationId)),
    registerNotificationSource: (workflowId: string, exitNodeId: string, enabled: boolean) =>
      controller.request(registerWorkflowNotificationSourceRequest(roomId, workflowId, exitNodeId, enabled)),
    attachWorkflowNotification: (sourceId: string, publicationRef: string) =>
      controller.request({ AttachWorkflowNotification: { session_id: roomId, source_id: sourceId, publication_ref: publicationRef } }),
    configureAppAutomation: (installationId: string, eventName: string, publicationRef: string) =>
      controller.request({
        ConfigureAppAutomation: {
          installation_id: installationId,
          automation_id: `notification-${crypto.randomUUID()}`,
          expected_revision: 0,
          event_name: eventName,
          session_id: roomId,
          publication_ref: publicationRef,
          queue_ref: null,
          scheduled: false,
        },
      }),
    removeNotificationBinding: (removePayload: Record<string, unknown>) => controller.request(removePayload),
    rebuildCodeSource: (workflowId: string, expectedRevision: number) =>
      controller.request(rebuildWorkflowCodeSourceRequest(roomId, workflowId, expectedRevision)),
    updateCodeSourceFromWorkflow: (workflowId: string, expectedRevision: number) =>
      controller.request(updateWorkflowCodeSourceFromWorkflowRequest(roomId, workflowId, expectedRevision)),
  }
}

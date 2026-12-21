// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { readRecordField } from "../platform/kernel-response.js"
import { bindWorkflowCodeSourceRequest, createWorkflowCodeArtifactRequest, exportWorkflowCodeSourceRequest, getWorkflowCodeArtifactRequest } from "@chariox/kernel-transport/workflow-requests"

interface WorkflowSourceDefinition {
  readonly id: string
  readonly revision?: number | null
  readonly code_source?: { readonly artifact_name: string } | null
}

/** Both editors read the bound artifact, or generate and bind one on first use. */
export async function loadWorkflowCodeSource(sessionId: string, workflow: WorkflowSourceDefinition, send: (request: Record<string, unknown>) => Promise<Record<string, unknown>>, bound: (response: Record<string, unknown>) => Promise<void>): Promise<string> {
  if (workflow.code_source) {
    const response = await send(getWorkflowCodeArtifactRequest(sessionId, workflow.code_source.artifact_name))
    const artifact = readRecordField(readRecordField(response, "WorkflowCodeArtifact"), "artifact")
    if (typeof artifact?.source === "string" && artifact.source.trim()) return artifact.source
    throw new Error("machine did not return stored workflow-code source")
  }
  const response = await send(exportWorkflowCodeSourceRequest(sessionId, { kind: "workflow", workflowRef: workflow.id }, "inline"))
  const exported = readRecordField(readRecordField(response, "WorkflowCodeSourceExported"), "export")
  let source = typeof exported?.source === "string" ? exported.source : ""
  if (!source.trim()) {
    const files: unknown[] = Array.isArray(exported?.files) ? exported.files : []
    for (const file of files) {
      const value = readRecordField({ file }, "file")
      if (value?.path === "workflow.js" && typeof value.contents === "string" && value.contents.trim()) { source = value.contents; break }
    }
  }
  if (!source.trim()) throw new Error("machine did not return workflow-code source")
  const name = `workflow-source-${sessionId}-${workflow.id}`
  await send(createWorkflowCodeArtifactRequest(sessionId, name, source))
  await bound(await send(bindWorkflowCodeSourceRequest(sessionId, workflow.id, name, "generated", workflow.revision ?? 0)))
  return source
}

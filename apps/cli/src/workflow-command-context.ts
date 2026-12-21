import type {
  RuntimeSession,
} from "./cli-types.js"

export type WorkflowCommandContextDeps = {
  selectedWorkflowId?: () => string | null
  sessionState: () => RuntimeSession
}

export type WorkflowCommandContext = ReturnType<typeof createWorkflowCommandContext>

export function createWorkflowCommandContext(deps: WorkflowCommandContextDeps) {
  const selectedWorkflowRef = () => {
    const selected = deps.selectedWorkflowId?.() ?? null
    return typeof selected === "string" && selected.trim().length > 0 ? selected : null
  }
  const workflowRefOrSelected = (workflowRef: string | null | undefined) => {
    if (workflowRef === undefined || workflowRef === null) {
      return selectedWorkflowRef()
    }
    return workflowRef.trim().length > 0 ? workflowRef : null
  }
  const isKnownWorkflowReference = (reference: string | undefined) => {
    if (!reference || reference.trim().length === 0) {
      return false
    }
    if (reference === selectedWorkflowRef()) {
      return true
    }
    return (deps.sessionState().workflows ?? []).some((workflow) => (
      workflow.id === reference || workflow.alias === reference
    ))
  }
  const firstWorkflowArgIsExplicit = (workflowRef: string | undefined) => (
    !selectedWorkflowRef() || isKnownWorkflowReference(workflowRef)
  )
  return {
    firstWorkflowArgIsExplicit,
    isKnownWorkflowReference,
    selectedWorkflowRef,
    workflowRefOrSelected,
  }
}

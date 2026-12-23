import type {
  RuntimeSession,
  WorkflowDefinition,
  WorkflowEndpointDefinition,
  WorkflowQueuedPrompt,
  WorkflowRun,
} from "./cli-types.js"
import type { WorkflowGateEntry } from "@chariox/kernel-client/kernel-types"

type FooterTone = "info" | "error"

export type WorkflowRunInvokePayload = { entry: WorkflowGateEntry } | ({
  workflow: WorkflowDefinition
  endpoint: WorkflowEndpointDefinition
  session: RuntimeSession
} & ({ workflow_run: WorkflowRun } | { queued_prompt: WorkflowQueuedPrompt }))

export type WorkflowInvokeCommandContext = {
  firstWorkflowArgIsExplicit: (workflowRef: string | undefined) => boolean
  workflowRefOrSelected: (workflowRef: string | null | undefined) => string | null
}

export type WorkflowInvokeCommandDeps = {
  invokeWorkflowEndpoint?: (
    workflowRef: string,
    endpointRef: string,
    prompt?: string | null,
    queueRef?: string | null,
  ) => Promise<WorkflowRunInvokePayload>
  applySessionState: (session: RuntimeSession) => void
  upsertWorkflowDefinition: (workflow: WorkflowDefinition) => void
  selectWorkflowCanvas: (workflowId: string | null) => void
  showWorkflowScreen: () => void
  flashFooter: (message: string, tone: FooterTone) => void
}

function hasOwnKey(value: unknown, key: string): boolean {
  return typeof value === "object"
    && value !== null
    && !Array.isArray(value)
    && Object.prototype.hasOwnProperty.call(value, key)
}

export async function handleWorkflowInvokeCommand(
  deps: WorkflowInvokeCommandDeps,
  context: WorkflowInvokeCommandContext,
  args: readonly string[],
): Promise<void> {
  const firstArg = args[1]
  const explicitWorkflowRef = context.firstWorkflowArgIsExplicit(firstArg) ? firstArg : null
  const workflowRef = context.workflowRefOrSelected(explicitWorkflowRef)
  const endpointRef = (explicitWorkflowRef ? args[2] : firstArg)?.trim()
  const promptArgs = args.slice(explicitWorkflowRef ? 3 : 2)
  const queueFlagIndex = promptArgs.findIndex((arg) => arg === "--queue")
  let queueRef: string | null = null
  if (queueFlagIndex >= 0) {
    const rawQueueRef = promptArgs[queueFlagIndex + 1]?.trim()
    if (!rawQueueRef || promptArgs.indexOf("--queue", queueFlagIndex + 1) >= 0) {
      deps.flashFooter("usage: /workflow run|start [workflow-ref] <endpoint-ref> [--queue <queue-ref>] [prompt]", "error")
      return
    }
    queueRef = rawQueueRef
  }
  const prompt = promptArgs
    .filter((_, index) => queueFlagIndex < 0 || (index !== queueFlagIndex && index !== queueFlagIndex + 1))
    .join(" ")
    .trim()
  if (!workflowRef || !endpointRef) {
    deps.flashFooter("usage: /workflow run|start [workflow-ref] <endpoint-ref> [prompt]", "error")
    return
  }
  if (!deps.invokeWorkflowEndpoint) {
    deps.flashFooter("workflow runtime commands unavailable", "error")
    return
  }
  const payload = await deps.invokeWorkflowEndpoint(workflowRef, endpointRef, prompt || null, queueRef)
  if (hasOwnKey(payload, "entry")) {
    const entryPayload = payload as { entry: WorkflowGateEntry }
    deps.flashFooter(`workflow entry ${entryPayload.entry.entry_id} [${entryPayload.entry.disposition}]`, "info")
    return
  }
  const runPayload = payload as Exclude<WorkflowRunInvokePayload, { entry: WorkflowGateEntry }>
  deps.applySessionState(runPayload.session)
  deps.upsertWorkflowDefinition(runPayload.workflow)
  deps.selectWorkflowCanvas(runPayload.workflow.id)
  deps.showWorkflowScreen()
  if (hasOwnKey(runPayload, "workflow_run")) {
    const started = runPayload as Extract<typeof runPayload, { workflow_run: WorkflowRun }>
    deps.flashFooter(
      `started workflow run ${started.workflow_run.id} [${String(started.workflow_run.status).toLowerCase()}]`,
      "info",
    )
  } else {
    const queued = runPayload as Extract<typeof runPayload, { queued_prompt: WorkflowQueuedPrompt }>
    deps.flashFooter(
      `queued workflow prompt ${queued.queued_prompt.id}`,
      "info",
    )
  }
}

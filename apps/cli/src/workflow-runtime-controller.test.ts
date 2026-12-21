import assert from "node:assert/strict"
import test from "node:test"

import type {
  WorkflowQueuedPrompt,
  RuntimeSession,
  WorkflowDefinition,
  WorkflowEndpointDefinition,
  WorkflowRun,
} from "./cli-types.js"
import { createWorkflowRuntimeController } from "./workflow-runtime-controller.js"

test("workflow runtime controller invokes endpoints and refreshes returned sessions", async () => {
  const refreshedSessions: RuntimeSession[] = []
  const nextSession = session("session-updated")
  const harness = createHarness({
    InvokeWorkflowEndpoint: {
      WorkflowRunInvoked: {
        workflow_run: workflowRun("run-1"),
        workflow: workflow(),
        endpoint: endpoint(),
        session: nextSession,
      },
    },
  }, refreshedSessions)

  const payload = await harness.controller.invokeWorkflowEndpoint("workflow-1", "endpoint-1", "ship it")

  assert.ok("workflow_run" in payload)
  assert.equal(payload.workflow_run.id, "run-1")
  assert.deepEqual(refreshedSessions, [nextSession])
  assert.deepEqual(harness.requests.at(-1), {
    InvokeWorkflowEndpoint: {
      session_id: "session-1",
      workflow_ref: "workflow-1",
      endpoint_ref: "endpoint-1",
      queue_ref: null,
      prompt: "ship it",
    },
  })
})

test("workflow runtime controller lists and removes queued prompts", async () => {
  const refreshedSessions: RuntimeSession[] = []
  const queueItem = queuedPrompt("queue-1")
  const queue = {
    id: "default",
    alias: "default",
    priority: 0,
    enabled: true,
    created_at_ms: 1,
    updated_at_ms: 1,
  }
  const nextSession = session("session-updated")
  const harness = createHarness({
    ListWorkflowPromptQueues: {
      WorkflowPromptQueuesListed: {
        queues: [queue],
      },
    },
    ListQueuedWorkflowPrompts: {
      QueuedWorkflowPromptsListed: {
        queued_prompts: [queueItem],
      },
    },
    RemoveQueuedWorkflowPrompt: {
      QueuedWorkflowPromptRemoved: {
        queued_prompt: queueItem,
        session: nextSession,
      },
    },
  }, refreshedSessions)

  assert.deepEqual(await harness.controller.listWorkflowPromptQueues(), [queue])
  assert.deepEqual(await harness.controller.listQueuedWorkflowPrompts(), [queueItem])
  const payload = await harness.controller.removeQueuedWorkflowPrompt("queue-1")

  assert.equal(payload.queued_prompt.id, "queue-1")
  assert.deepEqual(refreshedSessions, [nextSession])
})

test("workflow runtime controller cancels runs through the kernel request path", async () => {
  const refreshedSessions: RuntimeSession[] = []
  const nextSession = session("session-updated")
  const harness = createHarness({
    CancelWorkflowRun: {
      WorkflowRunCancelled: {
        workflow_run: workflowRun("run-1"),
        session: nextSession,
      },
    },
  }, refreshedSessions)

  const payload = await harness.controller.cancelWorkflowRun("run-1")

  assert.equal(payload.workflow_run.id, "run-1")
  assert.deepEqual(refreshedSessions, [nextSession])
  assert.deepEqual(harness.requests.at(-1), {
    CancelWorkflowRun: {
      session_id: "session-1",
      workflow_run_ref: "run-1",
    },
  })
})

test("workflow runtime controller pauses and resumes runs through the kernel request path", async () => {
  const refreshedSessions: RuntimeSession[] = []
  const pausedSession = session("session-paused")
  const resumedSession = session("session-resumed")
  const harness = createHarness({
    PauseWorkflowRun: {
      WorkflowRunPaused: {
        workflow_run: workflowRun("run-1"),
        session: pausedSession,
      },
    },
    ResumeWorkflowRun: {
      WorkflowRunResumed: {
        workflow_run: workflowRun("run-1"),
        session: resumedSession,
      },
    },
  }, refreshedSessions)

  await harness.controller.pauseWorkflowRun("run-1")
  assert.deepEqual(harness.requests.at(-1), {
    PauseWorkflowRun: {
      session_id: "session-1",
      workflow_run_ref: "run-1",
    },
  })

  await harness.controller.resumeWorkflowRun("run-1")
  assert.deepEqual(harness.requests.at(-1), {
    ResumeWorkflowRun: {
      session_id: "session-1",
      workflow_run_ref: "run-1",
    },
  })
  assert.deepEqual(refreshedSessions, [pausedSession, resumedSession])
})

test("workflow runtime controller lists every page of workflow runs", async () => {
  const requests: Record<string, unknown>[] = []
  const pages: Record<string, { workflow_runs: WorkflowRun[]; next_cursor: string | null }> = {
    "": { workflow_runs: [workflowRun("run-3")], next_cursor: "after-3" },
    "after-3": { workflow_runs: [workflowRun("run-2")], next_cursor: "after-2" },
    "after-2": { workflow_runs: [workflowRun("run-1")], next_cursor: null },
  }
  const controller = createWorkflowRuntimeController({
    sessionId: () => "session-1",
    applyWorkflowSessionRefresh: () => {},
    sendRequest: async (request) => {
      requests.push(request)
      const cursor = (request as { ListWorkflowRuns: { cursor?: string } }).ListWorkflowRuns.cursor ?? ""
      return { WorkflowRunsListed: pages[cursor] }
    },
  })

  const runs = await controller.listWorkflowRuns()

  assert.deepEqual(runs.map(run => run.id), ["run-3", "run-2", "run-1"])
  assert.equal(requests.length, 3)
})

test("workflow runtime controller pins session across pagination, rejects multi-page cursor cycles, and skips stale refreshes", async () => {
  let activeSession = "session-1"
  const pageSessions: string[] = []
  const refreshed: RuntimeSession[] = []
  const controller = createWorkflowRuntimeController({
    sessionId: () => activeSession,
    applyWorkflowSessionRefresh: (nextSession) => {
      refreshed.push(nextSession)
    },
    sendRequest: async (request) => {
      if ("ListWorkflowRuns" in request) {
        const req = request.ListWorkflowRuns as { session_id: string; cursor?: string }
        pageSessions.push(req.session_id)
        if (!req.cursor) {
          activeSession = "session-2"
          return { WorkflowRunsListed: { workflow_runs: [workflowRun("r1")], next_cursor: "c1" } }
        }
        return { WorkflowRunsListed: { workflow_runs: [workflowRun("r2")], next_cursor: null } }
      }
      activeSession = "session-3"
      return { WorkflowRunCancelled: { workflow_run: workflowRun("r1"), session: session("session-2") } }
    },
  })

  const runs = await controller.listWorkflowRuns()
  assert.deepEqual(runs.map((r) => r.id), ["r1", "r2"])
  assert.deepEqual(pageSessions, ["session-1", "session-1"])

  await controller.cancelWorkflowRun("r1")
  assert.deepEqual(refreshed, [])

  const cyclic = createWorkflowRuntimeController({
    sessionId: () => "session-1",
    applyWorkflowSessionRefresh: () => {},
    sendRequest: async (request) => {
      const cursor = (request as { ListWorkflowRuns: { cursor?: string } }).ListWorkflowRuns.cursor ?? ""
      if (cursor === "") return { WorkflowRunsListed: { workflow_runs: [], next_cursor: "a" } }
      if (cursor === "a") return { WorkflowRunsListed: { workflow_runs: [], next_cursor: "b" } }
      return { WorkflowRunsListed: { workflow_runs: [], next_cursor: "a" } }
    },
  })
  await assert.rejects(() => cyclic.listWorkflowRuns(), /same workflow run page cursor twice/)
})

function createHarness(
  responses: Record<string, Record<string, unknown>>,
  refreshedSessions: RuntimeSession[],
) {
  const requests: Record<string, unknown>[] = []
  const controller = createWorkflowRuntimeController({
    sessionId: () => "session-1",
    applyWorkflowSessionRefresh: (nextSession) => {
      refreshedSessions.push(nextSession)
    },
    sendRequest: async (request) => {
      requests.push(request)
      const variant = Object.keys(request)[0] ?? ""
      return responses[variant] ?? {}
    },
  })
  return { controller, requests }
}

function session(id: string): RuntimeSession {
  return { id } as RuntimeSession
}

function workflow(): WorkflowDefinition {
  return {
    id: "workflow-1",
    alias: "Workflow",
    nodes: [],
  }
}

function endpoint(): WorkflowEndpointDefinition {
  return {
    id: "endpoint-1",
    alias: null,
    entry_node_id: "node-1",
  }
}

function workflowRun(id: string): WorkflowRun {
  return {
    id,
    workflow_id: "workflow-1",
    status: "Running",
  } as unknown as WorkflowRun
}

function queuedPrompt(id: string): WorkflowQueuedPrompt {
  return {
    id,
    queue_id: "default",
    workflow_id: "workflow-1",
    endpoint_id: "endpoint-1",
    prompt: "queued prompt",
    source: "manual",
    status: "queued",
    created_at_ms: 1,
    updated_at_ms: 1,
  }
}

import assert from "node:assert/strict"
import test from "node:test"
import type { RuntimeSession } from "./cli-types.js"
import { handleRelayCloudCommand } from "./relay-cloud-command-handlers.js"
import { handleWorkflowEdgeCommand, handleWorkflowEdgeShorthandCommand } from "./workflow-edge-command-handlers.js"
import { handleWorkflowEndpointCommand } from "./workflow-endpoint-command-handlers.js"
import { handleWorkflowPublicationCommand } from "./workflow-event-publication-command-handler.js"
import { handleWorkflowInvokeCommand } from "./workflow-invoke-command-handler.js"

test("handleRelayCloudCommand rejects unknown logout flags and blank/extra client-token args", async () => {
  const footers: Array<{ message: string; tone: string }> = []
  let called = 0
  const deps = {
    appendNotice: () => {},
    flashFooter: (message: string, tone: "info" | "error") => { footers.push({ message, tone }) },
    formatError: String,
    sessionState: () => ({ id: "s1" } as unknown as RuntimeSession),
    getCloudRelayProfile: () => ({
      apiUrl: "https://cloud.example",
      email: "u@e.test",
      accountId: "a1",
      userId: "u1",
      accountSlug: "s",
      realmId: "r1",
      relayUrl: "wss://relay.example",
      issuerId: "i1",
    }),
    saveCloudRelayProfile: async () => { called += 1 },
    logoutCloudRelay: async () => { called += 1 },
    issueCloudClientRelayToken: async () => { called += 1; throw new Error("should not call") },
  }

  await handleRelayCloudCommand(deps, ["logout", "--revoke-clients"])
  assert.equal(footers.at(-1)?.tone, "error")
  await handleRelayCloudCommand(deps, ["client-token", "   "])
  assert.equal(footers.at(-1)?.tone, "error")
  await handleRelayCloudCommand(deps, ["client-token", "k1", "   "])
  assert.equal(footers.at(-1)?.tone, "error")
  await handleRelayCloudCommand(deps, ["client-token", "k1", "s1", "extra"])
  assert.equal(footers.at(-1)?.tone, "error")
  assert.equal(called, 0)
})

test("workflow edge, endpoint, and invoke commands reject missing flag values, blank refs, and extra args", async () => {
  const footers: string[] = []
  let mutations = 0
  const edgeDeps = {
    resolveSessionAgent: () => ({ agent: null, error: "not found" }),
    resolveWorkflow: async () => { mutations += 1; throw new Error("should not call") },
    upsertWorkflowDefinition: () => {},
    addWorkflowEdge: async () => { mutations += 1; throw new Error("should not call") },
    removeWorkflowEdge: async () => { mutations += 1; throw new Error("should not call") },
    applySessionState: () => {},
    selectWorkflowCanvas: () => {},
    showWorkflowScreen: () => {},
    flashFooter: (message: string) => { footers.push(message) },
  }
  const edgeCtx = {
    isKnownWorkflowReference: () => false,
    selectedWorkflowRef: () => "wf-1",
    workflowRefOrSelected: (ref: string | null | undefined) => ref ?? "wf-1",
  }

  await handleWorkflowEdgeCommand(edgeDeps, edgeCtx, ["edge", "add", "n1", "n2", "--handoff-schema"])
  await handleWorkflowEdgeCommand(edgeDeps, edgeCtx, ["edge", "add", "n1", "n2", "--handoff-schema", "   "])
  await handleWorkflowEdgeCommand(edgeDeps, edgeCtx, ["edge", "add", "wf-1", "n1", "n2", "extra"])
  await handleWorkflowEdgeCommand(edgeDeps, edgeCtx, ["edge", "remove", "wf-1", "e1", "extra"])
  await handleWorkflowEdgeShorthandCommand(edgeDeps, ["wf-1", "n1", "   "])

  const epDeps = {
    createWorkflowEndpoint: async () => { mutations += 1; throw new Error("should not call") },
    assignWorkflowEndpointAlias: async () => { mutations += 1; throw new Error("should not call") },
    bindWorkflowEndpoint: async () => { mutations += 1; throw new Error("should not call") },
    removeWorkflowEndpoint: async () => { mutations += 1; throw new Error("should not call") },
    applySessionState: () => {},
    selectWorkflowCanvas: () => {},
    flashFooter: (message: string) => { footers.push(message) },
  }
  const epCtx = {
    firstWorkflowArgIsExplicit: (ref: string | undefined) => Boolean(ref?.startsWith("wf-")),
    workflowRefOrSelected: (ref: string | null | undefined) => ref ?? "wf-1",
  }

  await handleWorkflowEndpointCommand(epDeps, epCtx, ["endpoint", "new", "n1", "   "])
  await handleWorkflowEndpointCommand(epDeps, epCtx, ["endpoint", "new", "wf-1", "n1", "alias", "extra"])
  await handleWorkflowEndpointCommand(epDeps, epCtx, ["endpoint", "alias", "ep-1", "   "])
  await handleWorkflowEndpointCommand(epDeps, epCtx, ["endpoint", "remove", "ep-1", "extra"])

  const invokeDeps = {
    invokeWorkflowEndpoint: async () => { mutations += 1; throw new Error("should not call") },
    applySessionState: () => {},
    upsertWorkflowDefinition: () => {},
    selectWorkflowCanvas: () => {},
    showWorkflowScreen: () => {},
    flashFooter: (message: string) => { footers.push(message) },
  }
  await handleWorkflowInvokeCommand(invokeDeps, epCtx, ["run", "ep-1", "--queue"])
  await handleWorkflowInvokeCommand(invokeDeps, epCtx, ["run", "ep-1", "--queue", "   "])
  await handleWorkflowInvokeCommand(invokeDeps, epCtx, ["run", "   "])

  assert.equal(mutations, 0)
  assert.equal(footers.length, 12)
})

test("handleWorkflowPublicationCommand skips applying stale session state after a Room switch", async () => {
  let currentRoomId = "room-1"
  const applied: string[] = []
  await handleWorkflowPublicationCommand({
    sessionState: () => ({
      id: currentRoomId,
      workspace_id: "/w",
      worktree_id: "/w",
      focused_agent_id: "ag-1",
      workflows: [{ id: "wf-1", nodes: [], edges: [], endpoints: [] }],
      agents: [],
    } as unknown as RuntimeSession),
    currentWorkspaceTarget: () => "/w",
    selectedWorkflowId: () => "wf-1",
    applySessionState: (next) => { applied.push(next.id) },
    appendNotice: () => {},
    flashFooter: () => {},
    sendWorkflowEventPublicationRequest: async (request) => {
      if ("ListWorkflows" in request) return { WorkflowsListed: { workflows: [{ id: "wf-1", nodes: [], edges: [], endpoints: [] }] } }
      // Simulate user switching Rooms while CreateWorkflowPublication is in flight
      currentRoomId = "room-2"
      return {
        WorkflowPublicationCreated: {
          publication: { id: "pub-1", alias: "ev", workflow_id: "wf-1", endpoint_id: "ep-1", kind: "event_based", enabled: true },
          session: { id: "room-1", workflows: [], agents: [] },
        },
      }
    },
  }, ["create", "ep-1", "ev", "--kind", "event_based"])

  assert.deepEqual(applied, [], "switched Room must not be overwritten by previous Room's publication response")
})

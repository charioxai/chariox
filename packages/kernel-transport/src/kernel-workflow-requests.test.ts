// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import {
  addWorkflowRegistryEntryFromWorkflowRequest,
  bindWorkflowPublicationDeploymentRequest,
  controlWorkflowPublicationRuntimeRequest,
  createWorkflowPublicationRequest,
  disableWorkflowPublicationRequest,
  deleteWorkflowRegistryEntryRequest,
  exportWorkflowCodePackageRequest,
  exportWorkflowCodeSourceRequest,
  exportWorkflowPublicationPackageRequest,
  getWorkflowRegistryEntryRequest,
  kernelSupportsWorkflowCodeRoundTrip,
  listWorkflowPublicationsRequest,
  listWorkflowRunsRequest,
  listWorkflowRegistryRequest,
  loadWorkflowRegistryEntryRequest,
  rebuildWorkflowCodeSourceRequest,
  resolveWorkflowRequest,
  runWorkflowRegistryEntryRequest,
  updateWorkflowCodeSourceFromWorkflowRequest,
} from "./workflow-requests.js"

test("workflow source round-trip requests require previews before confirmation", () => {
  assert.equal(kernelSupportsWorkflowCodeRoundTrip(255), false)
  assert.equal(kernelSupportsWorkflowCodeRoundTrip(256), true)
  assert.deepEqual(rebuildWorkflowCodeSourceRequest("session-1", "workflow-1", 7), {
    RebuildWorkflowCodeSource: {
      session_id: "session-1",
      workflow_ref: "workflow-1",
      expected_workflow_revision: 7,
      confirm: false,
    },
  })
  assert.deepEqual(updateWorkflowCodeSourceFromWorkflowRequest("session-1", "workflow-1", 8, "generated-sha"), {
    UpdateWorkflowCodeSourceFromWorkflow: {
      session_id: "session-1",
      workflow_ref: "workflow-1",
      expected_workflow_revision: 8,
      expected_generated_source_sha256: "generated-sha",
      confirm: true,
    },
  })
})

test("workflow run history requests preserve pagination", () => {
  assert.deepEqual(resolveWorkflowRequest("session-1", "reviewer-workflow"), {
    ResolveWorkflow: {
      session_id: "session-1",
      workflow_ref: "reviewer-workflow",
    },
  })
  assert.deepEqual(listWorkflowRunsRequest("session-1", "workflow-1", {
    cursor: "older-page",
    limit: 50,
  }), {
    ListWorkflowRuns: {
      session_id: "session-1",
      workflow_ref: "workflow-1",
      cursor: "older-page",
      limit: 50,
    },
  })
})

test("workflow trigger package requests match kernel shapes", () => {
  assert.deepEqual(listWorkflowPublicationsRequest("session-1"), {
    ListWorkflowPublications: {
      session_id: "session-1",
    },
  })
  assert.deepEqual(createWorkflowPublicationRequest("session-1", "workflow-1", "endpoint-1", {
    expectedWorkflowRevision: 7,
    operationKey: "deployment-setup:setup-1:publication",
    alias: "dashboard",
    route: "/final/*",
    methods: ["GET"],
    transport: { kind: "human_http" },
    parser: { kind: "path_template", template: "/final/:prompt" },
    traceExposure: { nodes: { "node-1": ["output_summary"] } },
    mode: "async",
  }), {
    CreateWorkflowPublication: {
      session_id: "session-1",
      workflow_ref: "workflow-1",
      endpoint_ref: "endpoint-1",
      expected_workflow_revision: 7,
      operation_key: "deployment-setup:setup-1:publication",
      queue_ref: null,
      alias: "dashboard",
      route: "/final/*",
      methods: ["GET"],
      transport: { kind: "human_http" },
      parser: { kind: "path_template", template: "/final/:prompt" },
      input_schema: null,
      trace_exposure: { nodes: { "node-1": ["output_summary"] } },
      mode: "async",
      sync_timeout_ms: null,
      poll_ms: null,
    },
  })
  assert.deepEqual(createWorkflowPublicationRequest("session-1", "workflow-1", "endpoint-1", {
    alias: "daily-summary",
    queueRef: "default",
    kind: "schedule_only",
    transport: null,
    traceExposure: { nodes: { "node-1": ["output_summary"] } },
  }), {
    CreateWorkflowPublication: {
      session_id: "session-1",
      workflow_ref: "workflow-1",
      endpoint_ref: "endpoint-1",
      expected_workflow_revision: null,
      operation_key: null,
      queue_ref: "default",
      alias: "daily-summary",
      kind: "schedule_only",
      route: null,
      methods: [],
      transport: null,
      parser: null,
      input_schema: null,
      trace_exposure: { nodes: { "node-1": ["output_summary"] } },
      mode: null,
      sync_timeout_ms: null,
      poll_ms: null,
    },
  })
  assert.deepEqual(exportWorkflowPublicationPackageRequest("session-1", "publication-1", {
    kernelUrl: "ws://127.0.0.1:43118",
    agentApp: { enabled: true, routes: [{ path: "/add/*" }] },
    agentAppAssetsDir: "/tmp/shopping-app",
  }), {
    ExportWorkflowPublicationPackage: {
      session_id: "session-1",
      publication_ref: "publication-1",
      kernel_url: "ws://127.0.0.1:43118",
      agent_app: { enabled: true, routes: [{ path: "/add/*" }] },
      agent_app_assets_dir: "/tmp/shopping-app",
    },
  })
  assert.deepEqual(controlWorkflowPublicationRuntimeRequest("session-1", "publication-1", "start", {
    host: "127.0.0.1",
    port: 3000,
    kernelUrl: "ws://127.0.0.1:43118",
  }), {
    ControlWorkflowPublicationRuntime: {
      session_id: "session-1",
      publication_ref: "publication-1",
      action: "start",
      host: "127.0.0.1",
      port: 3000,
      kernel_url: "ws://127.0.0.1:43118",
    },
  })
  assert.deepEqual(controlWorkflowPublicationRuntimeRequest("session-1", "publication-1", "stop"), {
    ControlWorkflowPublicationRuntime: {
      session_id: "session-1",
      publication_ref: "publication-1",
      action: "stop",
      host: null,
      port: null,
      kernel_url: null,
    },
  })
  assert.deepEqual(bindWorkflowPublicationDeploymentRequest("session-1", "publication-1", {
    setupId: "setup-1",
    operationKey: "deployment-setup:setup-1:runtime",
    deploymentId: "deployment-1",
    environmentId: "environment-1",
    releaseId: "release-1",
    packageDigest: `sha256:${"a".repeat(64)}`,
    desiredRevision: 7,
    callerClaimsPublicKeyPem: "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA/pMgE2dD4Y9eL57S6f9+lve+T2A4M0ueD5GmOZfHjkI=\n-----END PUBLIC KEY-----\n",
  }), {
    BindWorkflowPublicationDeployment: {
      session_id: "session-1",
      publication_ref: "publication-1",
      setup_id: "setup-1",
      operation_key: "deployment-setup:setup-1:runtime",
      deployment_id: "deployment-1",
      environment_id: "environment-1",
      release_id: "release-1",
      package_digest: `sha256:${"a".repeat(64)}`,
      desired_revision: 7,
      caller_claims_public_key_pem: "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA/pMgE2dD4Y9eL57S6f9+lve+T2A4M0ueD5GmOZfHjkI=\n-----END PUBLIC KEY-----\n",
    },
  })
  assert.deepEqual(exportWorkflowCodeSourceRequest("session-1", { kind: "workflow", workflowRef: "workflow-1" }, "inline"), {
    ExportWorkflowCodeSource: {
      session_id: "session-1",
      target: { kind: "workflow", workflow_ref: "workflow-1" },
      format: "inline",
      agent_mode: "portable_generated",
    },
  })
  assert.deepEqual(exportWorkflowCodeSourceRequest("session-1", { kind: "artifact", name: "review-loop" }, "directory", "existing_agents"), {
    ExportWorkflowCodeSource: {
      session_id: "session-1",
      target: { kind: "artifact", name: "review-loop" },
      format: "directory",
      agent_mode: "existing_agents",
    },
  })
  assert.deepEqual(exportWorkflowCodePackageRequest("session-1", "review-loop"), {
    ExportWorkflowCodePackage: {
      session_id: "session-1",
      name: "review-loop",
    },
  })
  assert.deepEqual(exportWorkflowCodePackageRequest("session-1", "review-loop-package", { kind: "workflow", workflowRef: "workflow-1" }), {
    ExportWorkflowCodePackage: {
      session_id: "session-1",
      name: "review-loop-package",
      target: { kind: "workflow", workflow_ref: "workflow-1" },
      agent_mode: "portable_generated",
    },
  })
  assert.deepEqual(listWorkflowRegistryRequest("session-1"), {
    ListWorkflowRegistry: { session_id: "session-1" },
  })
  assert.deepEqual(getWorkflowRegistryEntryRequest("session-1", "dev-team-small"), {
    GetWorkflowRegistryEntry: { session_id: "session-1", name: "dev-team-small" },
  })
  assert.deepEqual(addWorkflowRegistryEntryFromWorkflowRequest("session-1", "dev-team-small", "workflow-1", "user", "existing_agents"), {
    AddWorkflowRegistryEntryFromWorkflow: {
      session_id: "session-1",
      name: "dev-team-small",
      workflow_ref: "workflow-1",
      scope: "user",
      agent_mode: "existing_agents",
    },
  })
  assert.deepEqual(deleteWorkflowRegistryEntryRequest("session-1", "dev-team-small", "workspace"), {
    DeleteWorkflowRegistryEntry: { session_id: "session-1", name: "dev-team-small", scope: "workspace" },
  })
  assert.deepEqual(loadWorkflowRegistryEntryRequest("session-1", "dev-team-small", [{ node: "reviewer", provider: "codex", model: "demo-model-1" }], { bracket_size: 4 }), {
    LoadWorkflowRegistryEntry: {
      session_id: "session-1",
      name: "dev-team-small",
      parameters: { bracket_size: 4 },
      provider_rebindings: [{ node: "reviewer", provider: "codex", model: "demo-model-1", effort: null, account_profile: null }],
    },
  })
  assert.deepEqual(runWorkflowRegistryEntryRequest("session-1", "dev-team-small", "entry", "Ship it", "urgent", [{ node: "planner", provider: "claude" }], { dry_run: true }, [{ node: "planner", agentRef: "agent-1" }]), {
    RunWorkflowRegistryEntry: {
      session_id: "session-1",
      name: "dev-team-small",
      parameters: { dry_run: true },
      endpoint_ref: "entry",
      prompt: "Ship it",
      queue_ref: "urgent",
      provider_rebindings: [{ node: "planner", provider: "claude", model: null, effort: null, account_profile: null }],
      agent_rebindings: [{ node: "planner", agent_ref: "agent-1" }],
    },
  })
})

test("workflow trigger disable request uses the shared kernel protocol", () => {
  assert.deepEqual(
    disableWorkflowPublicationRequest("session-1", "publication-1"),
    {
      DisableWorkflowPublication: {
        session_id: "session-1",
        publication_ref: "publication-1",
      },
    },
  )
})

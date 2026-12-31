// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import {
  deleteCredentialSecretRequest,
  getCredentialVaultStatusRequest,
  listCredentialsRequest,
  lockCredentialVaultRequest,
  manageCredentialVaultRequest,
  setCredentialSecretRequest,
  upsertCredentialRequest,
  type CharioxCredentialConfig,
} from "./extension-requests.js"

import {
  aliasAgentRequest,
  aliasSessionRequest,
  ackMetaagentEventsRequest,
  accountBoundSubstitutesMinimumProtocolVersion,
  orderedSubstitutesMinimumProtocolVersion,
  armDeploymentCredentialEnrollmentRequest,
  abortMetaagentTaskRequest,
  approveRemoteMachineRequest,
  createSessionInviteRequest,
  deleteSessionRequest,
  endSessionRequest,
  forkAgentRequest,
  forgetRemoteMachineRequest,
  getMetaagentTurnBlobRequest,
  getMetaagentTurnOverviewRequest,
  getProviderCatalogRequest,
  joinSessionInviteRequest,
  launchProviderRunRequest,
  launchProviderRunsRequest,
  listMetaagentEventsRequest,
  listProviderProcessesRequest,
  listRemoteMachineKernelsRequest,
  listRemoteMachinesRequest,
  listSessionMembersRequest,
  listSlicesRequest,
  listSliceAuditRequest,
  createSliceRequest,
  getSliceDisplayEndpointRequest,
  kernelSupportsSelkiesDisplayAdmission,
  getSliceLogsRequest,
  saveSliceStateRequest,
  startSliceProviderLoginRequest,
  stopSliceRequest,
  setSliceProviderAuthAliasRequest,
  removeSliceProviderAuthRequest,
  pauseMetaagentTaskRequest,
  queryRecallRequest,
  readMetaagentEventRequest,
  renameRemoteMachineRequest,
  respondToInteractionRequest,
  revokeSessionInviteRequest,
  resumeMetaagentTaskRequest,
  searchMetaagentCommandsRequest,
  searchRecallRequest,
  semanticSearchRecallRequest,
  spawnAgentRequest,
  spawnAgentsRequest,
  submitPromptsRequest,
  teardownProviderProcessesRequest,
  undoTurnRequest,
  updateAgentConfigRequest,
  updateAgentProfileRequest,
  updateAgentSubstitutesRequest,
  kernelSupportsAccountBoundSubstitutes,
  kernelSupportsOrderedSubstitutes,
  updateMetaagentTaskRequest,
} from "./kernel-requests.js"

test("provider catalog request matches protocol 269", () => {
  assert.deepEqual(getProviderCatalogRequest(269), {
    GetProviderCatalog: {
      provider: null,
      account_profiles: {},
      execution_location: { kind: "local" },
    },
  })
})

test("Selkies display admission requires local daemon protocol 293", () => {
  assert.equal(kernelSupportsSelkiesDisplayAdmission(undefined), false)
  assert.equal(kernelSupportsSelkiesDisplayAdmission(null), false)
  assert.equal(kernelSupportsSelkiesDisplayAdmission(292), false)
  assert.equal(kernelSupportsSelkiesDisplayAdmission(293), true)
})

test("deployment credential enrollment arm request matches protocol 241", () => {
  assert.deepEqual(
    armDeploymentCredentialEnrollmentRequest(
      "session-1",
      "attachment-1",
      "agent-1",
      "enrollment-1",
      "profile-1",
      7,
    ),
    {
      ArmDeploymentCredentialEnrollment: {
        session_id: "session-1",
        attachment_id: "attachment-1",
        agent_id: "agent-1",
        enrollment_id: "enrollment-1",
        profile_id: "profile-1",
        target_version: 7,
      },
    },
  )
})

test("credential vault requests match kernel credential shapes", () => {
  const credential = {
    id: "drill-browser-password",
    source: { type: "vault", key: "drill-browser-password" },
    allowed_uses: ["browser"],
    injection: { kind: "browser" },
  } satisfies CharioxCredentialConfig
  assert.deepEqual(listCredentialsRequest(), { ListCredentials: null })
  assert.deepEqual(upsertCredentialRequest(credential), { UpsertCredential: { credential } })
  assert.deepEqual(setCredentialSecretRequest("drill-browser-password", "secret"), {
    SetCredentialSecret: { key: "drill-browser-password", value: "secret" },
  })
  assert.deepEqual(setCredentialSecretRequest("drill-browser-password", "secret", { sessionId: "session-1", agentId: "agent-1" }), {
    SetCredentialSecret: { session_id: "session-1", agent_id: "agent-1", key: "drill-browser-password", value: "secret" },
  })
  assert.deepEqual(deleteCredentialSecretRequest("drill-browser-password"), {
    DeleteCredentialSecret: { key: "drill-browser-password" },
  })
  assert.deepEqual(getCredentialVaultStatusRequest(), { GetCredentialVaultStatus: null })
  assert.deepEqual(lockCredentialVaultRequest(), { LockCredentialVault: null })
  assert.deepEqual(manageCredentialVaultRequest("session-1", "agent-1"), {
    ManageCredentialVault: { session_id: "session-1", agent_id: "agent-1" },
  })
})

test("turn undo and agent fork requests match kernel protocol", () => {
  assert.deepEqual(undoTurnRequest("session-1"), {
    UndoTurn: {
      session_id: "session-1",
      agent_ref: null,
      turn_ref: null,
    },
  })
  assert.deepEqual(undoTurnRequest("session-1", "builder", "turn-1"), {
    UndoTurn: {
      session_id: "session-1",
      agent_ref: "builder",
      turn_ref: "turn-1",
    },
  })
  assert.deepEqual(forkAgentRequest("session-1"), {
    ForkAgent: {
      session_id: "session-1",
      source_agent_ref: null,
      alias: null,
    },
  })
  assert.deepEqual(forkAgentRequest("session-1", "agent-1", "fork"), {
    ForkAgent: {
      session_id: "session-1",
      source_agent_ref: "agent-1",
      alias: "fork",
    },
  })
})

test("session collaboration requests match kernel shapes", () => {
  assert.deepEqual(listSessionMembersRequest("session-1"), {
    ListSessionMembers: {
      session_id: "session-1",
    },
  })
  assert.deepEqual(createSessionInviteRequest("session-1", null, 2), {
    CreateSessionInvite: {
      session_id: "session-1",
      expires_in_ms: null,
      max_uses: 2,
      collaboration_level: "private",
    },
  })
  assert.deepEqual(joinSessionInviteRequest("invite-token", "user-2"), {
    JoinSessionInvite: {
      invite_token: "invite-token",
      user_id: "user-2",
    },
  })
  assert.deepEqual(revokeSessionInviteRequest("session-1", "invite-1"), {
    RevokeSessionInvite: {
      session_id: "session-1",
      invite_id: "invite-1",
    },
  })
})

test("launch provider run request matches kernel provider switch shape", () => {
  assert.deepEqual(
    launchProviderRunRequest("session-1", "codex", "default", "codex/demo-model-3", "", "agent-1"),
    {
      LaunchProviderRun: {
        session_id: "session-1",
        agent_id: "agent-1",
        adapter_key: "codex",
        provider: "codex",
        account_profile: "default",
        model: "demo-model-3",
        variant: null,
      },
    },
  )
  assert.deepEqual(
    launchProviderRunRequest("session-1", "opencode", "default", "demo-model-2", "high", "agent-2", { nativeTui: true }),
    {
      LaunchProviderRun: {
        session_id: "session-1",
        agent_id: "agent-2",
        adapter_key: "opencode",
        provider: "opencode",
        account_profile: "default",
        model: "demo-model-2",
        variant: "high",
        structured_endpoint: null,
        provider_session_id: null,
        native_tui: true,
      },
    },
  )
})

test("launch provider runs request batches provider launch payloads", () => {
  assert.deepEqual(
    launchProviderRunsRequest([
      {
        sessionId: "session-1",
        provider: "codex",
        accountProfile: "default",
        model: "codex/demo-model-3",
        effort: "",
        agentId: "agent-1",
      },
      {
        sessionId: "session-1",
        provider: "opencode",
        accountProfile: "work",
        model: "demo-model-2",
        effort: "high",
        agentId: "agent-2",
        native: { nativeTui: true },
      },
    ], 2),
    {
      LaunchProviderRuns: {
        max_concurrency: 2,
        launches: [
          {
            session_id: "session-1",
            agent_id: "agent-1",
            adapter_key: "codex",
            provider: "codex",
            account_profile: "default",
            model: "demo-model-3",
            variant: null,
          },
          {
            session_id: "session-1",
            agent_id: "agent-2",
            adapter_key: "opencode",
            provider: "opencode",
            account_profile: "work",
            model: "demo-model-2",
            variant: "high",
            structured_endpoint: null,
            provider_session_id: null,
            native_tui: true,
          },
        ],
      },
    },
  )
})

test("launch provider runs request rejects malformed batch targets", () => {
  assert.throws(
    () => launchProviderRunsRequest([
      {
        sessionId: "session-1",
        provider: "codex",
        accountProfile: "default",
        model: "codex/demo-model-3",
        effort: "",
        agentId: "agent-1",
      },
      {
        sessionId: "session-1",
        provider: "opencode",
        accountProfile: "work",
        model: "demo-model-2",
        effort: "high",
        agentId: "agent-1",
      },
    ]),
    /duplicate target agents/,
  )
  assert.throws(
    () => launchProviderRunsRequest([
      {
        sessionId: "session-1",
        provider: "codex",
        accountProfile: "default",
        model: "codex/demo-model-3",
        effort: "",
        agentId: "agent-1",
      },
      {
        sessionId: "session-2",
        provider: "opencode",
        accountProfile: "work",
        model: "demo-model-2",
        effort: "high",
        agentId: "agent-2",
      },
    ]),
    /multiple sessions/,
  )
})

test("submit prompts request batches prompt submissions", () => {
  assert.deepEqual(
    submitPromptsRequest("session-1", "attachment-1", [
      { targetAgentId: "agent-1", prompt: "one" },
      { targetAgentId: "agent-2", prompt: "two", attachments: [{ url: "file:///tmp/a.txt", mime: "text/plain", filename: "a.txt" }] },
    ], 8),
    {
      SubmitPrompts: {
        session_id: "session-1",
        attachment_id: "attachment-1",
        max_concurrency: 8,
        prompts: [
          { session_id: null, attachment_id: null, target_agent_id: "agent-1", prompt: "one", attachments: [] },
          { session_id: null, attachment_id: null, target_agent_id: "agent-2", prompt: "two", attachments: [{ url: "file:///tmp/a.txt", mime: "text/plain", filename: "a.txt" }] },
        ],
      },
    },
  )
})

test("submit prompts request rejects duplicate batch targets", () => {
  assert.throws(
    () => submitPromptsRequest("session-1", "attachment-1", [
      { targetAgentId: "agent-1", prompt: "one" },
      { targetAgentId: "agent-1", prompt: "two" },
    ]),
    /duplicate target agents/,
  )
})

test("list provider processes request matches kernel diagnostic shape", () => {
  assert.deepEqual(listProviderProcessesRequest(), {
    ListProviderProcesses: {
      provider: null,
    },
  })
  assert.deepEqual(listProviderProcessesRequest("codex"), {
    ListProviderProcesses: {
      provider: "codex",
    },
  })
  assert.deepEqual(teardownProviderProcessesRequest("codex"), {
    TeardownProviderProcesses: {
      provider: "codex",
      force: false,
    },
  })
})

test("update agent config request matches kernel agent override shape", () => {
  assert.deepEqual(
    updateAgentConfigRequest({
      sessionId: "session-1",
      agentId: "agent-1",
      executionMode: "plan",
      permissionLevel: "required",
      workspaceId: "/repo",
      worktreeId: "/repo-feature",
    }),
    {
      UpdateAgentConfig: {
        session_id: "session-1",
        agent_id: "agent-1",
        execution_mode: "plan",
        clear_execution_mode: false,
        permission_level: "required",
        clear_permission_level: false,
        workspace_id: "/repo",
        clear_workspace_id: false,
        worktree_id: "/repo-feature",
        clear_worktree_id: false,
      },
    },
  )
})

test("update agent config request carries the usage-limit decision alone, as the kernel reads it", () => {
  const base = { session_id: "session-1", agent_id: "agent-1", execution_mode: null, clear_execution_mode: false, permission_level: null, clear_permission_level: false, workspace_id: null, clear_workspace_id: false, worktree_id: null, clear_worktree_id: false }
  for (const usageLimit of [{ action: "resume_when_back" }, { action: "not_now" }, { action: "cancel" }, { action: "continue_on", account_profile: "work" }] as const) {
    assert.deepEqual(updateAgentConfigRequest({ sessionId: "session-1", agentId: "agent-1", usageLimit }), { UpdateAgentConfig: { ...base, usage_limit: usageLimit } })
  }
})

test("alias agent request matches kernel identity metadata shape", () => {
  assert.deepEqual(
    aliasAgentRequest("session-1", "agent-1", "review"),
    {
      AliasAgent: {
        session_id: "session-1",
        agent_id: "agent-1",
        alias: "review",
      },
    },
  )
})

test("alias session request matches kernel session metadata shape", () => {
  assert.deepEqual(
    aliasSessionRequest("session-1", "review"),
    {
      AliasSession: {
        session_id: "session-1",
        alias: "review",
      },
    },
  )
})

test("metaagent event inbox requests match kernel shapes", () => {
  assert.deepEqual(searchMetaagentCommandsRequest("session-1", "meta-1", { query: "agent", tag: "agent", scope: "session", mutates: true, policy: "allow", limit: 5 }), {
    SearchMetaagentCommands: {
      session_id: "session-1",
      metaagent_id: "meta-1",
      query: "agent",
      tag: "agent",
      scope: "session",
      mutates: true,
      policy: "allow",
      limit: 5,
    },
  })
  assert.deepEqual(getMetaagentTurnOverviewRequest("session-1", "meta-1", { agentRef: "worker", turnRef: "turn-1", turnsBack: 1, limit: 50 }), {
    GetMetaagentTurnOverview: {
      session_id: "session-1",
      metaagent_id: "meta-1",
      agent_ref: "worker",
      turn_ref: "turn-1",
      turns_back: 1,
      limit: 50,
    },
  })
  assert.deepEqual(getMetaagentTurnBlobRequest("session-1", "meta-1", "blob-1"), {
    GetMetaagentTurnBlob: {
      session_id: "session-1",
      metaagent_id: "meta-1",
      blob_id: "blob-1",
    },
  })
  assert.deepEqual(listMetaagentEventsRequest("session-1", "meta-1", { limit: 25, status: "unacked", kind: "agent.turn.completed" }), {
    ListMetaagentEvents: {
      session_id: "session-1",
      metaagent_id: "meta-1",
      limit: 25,
      status: "unacked",
      kind: "agent.turn.completed",
    },
  })
  assert.deepEqual(readMetaagentEventRequest("session-1", "meta-1", "event-1"), {
    ReadMetaagentEvent: {
      session_id: "session-1",
      metaagent_id: "meta-1",
      event_id: "event-1",
    },
  })
  assert.deepEqual(ackMetaagentEventsRequest("session-1", "meta-1", { eventId: "event-1" }), {
    AckMetaagentEvents: {
      session_id: "session-1",
      metaagent_id: "meta-1",
      event_id: "event-1",
      event_ids: null,
      up_to_sequence: null,
    },
  })
  assert.deepEqual(ackMetaagentEventsRequest("session-1", "meta-1", { eventIds: ["event-1", "event-2"], upToSequence: 42 }), {
    AckMetaagentEvents: {
      session_id: "session-1",
      metaagent_id: "meta-1",
      event_id: null,
      event_ids: ["event-1", "event-2"],
      up_to_sequence: 42,
    },
  })
})

test("respond to interaction request matches kernel runtime interaction shape", () => {
  assert.deepEqual(
    respondToInteractionRequest("session-1", "interaction-1", "choice-green"),
    {
      RespondToInteraction: {
        session_id: "session-1",
        interaction_id: "interaction-1",
        choice_id: "choice-green",
        custom_reply: null,
      },
    },
  )
  assert.deepEqual(
    respondToInteractionRequest("session-1", "interaction-1", "custom", "typed option"),
    {
      RespondToInteraction: {
        session_id: "session-1",
        interaction_id: "interaction-1",
        choice_id: "custom",
        custom_reply: "typed option",
      },
    },
  )
  // Protocol 392: a critical approval carries the passkey and an optional window.
  assert.deepEqual(
    respondToInteractionRequest("session-1", "interaction-1", "approve", null, { passkey: "pk", rememberMinutes: 5 }),
    {
      RespondToInteraction: {
        session_id: "session-1",
        interaction_id: "interaction-1",
        choice_id: "approve",
        custom_reply: null,
        passkey: "pk",
        passkey_remember_minutes: 5,
      },
    },
  )
  assert.equal("passkey_remember_minutes" in respondToInteractionRequest("s", "i", "approve", null, { passkey: "pk" }).RespondToInteraction, false)
  // Protocol 1128 (row 2989): sign-in cards carry username alongside custom_reply.
  assert.deepEqual(
    respondToInteractionRequest("session-1", "interaction-1", "secret", "demo-pass", null, null, "demo-user"),
    {
      RespondToInteraction: {
        session_id: "session-1",
        interaction_id: "interaction-1",
        choice_id: "secret",
        custom_reply: "demo-pass",
        username: "demo-user",
      },
    },
  )
  assert.equal("username" in respondToInteractionRequest("s", "i", "secret", "demo-pass").RespondToInteraction, false)
})

test("spawn agent request supports no alias", () => {
  assert.deepEqual(
    spawnAgentRequest("session-1", null, null, null, null, null, null, "/repo"),
    {
      SpawnAgent: {
        session_id: "session-1",
        provider: null,
        alias: null,
        model: null,
        effort: null,
        execution_mode: null,
        permission_level: null,
        worktree_id: "/repo",
        kernel_ref: null,
        worktree_placement: null,
      },
    },
  )
})

test("spawn agent request can target a worker kernel", () => {
  assert.deepEqual(
    spawnAgentRequest("session-1", "codex", "worker", "demo-model-1", "medium", "build", "yolo", null, "kernel-worker"),
    {
      SpawnAgent: {
        session_id: "session-1",
        provider: "codex",
        alias: "worker",
        model: "demo-model-1",
        effort: "medium",
        execution_mode: "build",
        permission_level: "yolo",
        worktree_id: null,
        kernel_ref: "kernel-worker",
        worktree_placement: null,
      },
    },
  )
})

test("spawn agent request can target a slice", () => {
  assert.deepEqual(
    spawnAgentRequest("session-1", "codex", "worker", "demo-model-1", "medium", "build", "yolo", "/repo", null, "slice-dev"),
    {
      SpawnAgent: {
        session_id: "session-1",
        provider: "codex",
        alias: "worker",
        model: "demo-model-1",
        effort: "medium",
        execution_mode: "build",
        permission_level: "yolo",
        worktree_id: "/repo",
        kernel_ref: null,
        slice_ref: "slice-dev",
        worktree_placement: null,
      },
    },
  )
})

test("spawn agent request does not emit deprecated metaagent creation flag", () => {
  assert.deepEqual(
    spawnAgentRequest("session-1", "codex", "meta", "demo-model-1", "medium", "build", "yolo", "/repo", null, null),
    {
      SpawnAgent: {
        session_id: "session-1",
        provider: "codex",
        alias: "meta",
        model: "demo-model-1",
        effort: "medium",
        execution_mode: "build",
        permission_level: "yolo",
        worktree_id: "/repo",
        kernel_ref: null,
        worktree_placement: null,
      },
    },
  )
})

test("spawn agent request carries selected account profile", () => {
  assert.deepEqual(
    spawnAgentRequest("session-1", "codex", null, null, null, null, null, null, null, null, "work"),
    {
      SpawnAgent: {
        session_id: "session-1",
        provider: "codex",
        account_profile: "work",
        alias: null,
        model: null,
        effort: null,
        execution_mode: null,
        permission_level: null,
        worktree_id: null,
        kernel_ref: null,
        worktree_placement: null,
      },
    },
  )
})

test("spawn agents request batches multiple kernel-owned agent creations", () => {
  assert.deepEqual(
    spawnAgentsRequest("session-1", [
      {
        provider: "codex",
        alias: "worker-1",
        model: "demo-model-1",
        effort: "medium",
        executionMode: "build",
        permissionLevel: "yolo",
        worktreeId: "/repo/worker-1",
        kernelRef: "kernel-worker",
      },
      {
        provider: "codex",
        alias: "worker-2",
        model: "demo-model-1",
        effort: "medium",
        executionMode: "build",
        permissionLevel: "yolo",
        worktreeId: "/repo/worker-2",
        sliceRef: "slice-dev",
      },
    ]),
    {
      SpawnAgents: {
        session_id: "session-1",
        agents: [
          {
            provider: "codex",
            alias: "worker-1",
            model: "demo-model-1",
            effort: "medium",
            execution_mode: "build",
            permission_level: "yolo",
            worktree_id: "/repo/worker-1",
            kernel_ref: "kernel-worker",
            worktree_placement: null,
          },
          {
            provider: "codex",
            alias: "worker-2",
            model: "demo-model-1",
            effort: "medium",
            execution_mode: "build",
            permission_level: "yolo",
            worktree_id: "/repo/worker-2",
            kernel_ref: null,
            slice_ref: "slice-dev",
            worktree_placement: null,
          },
        ],
      },
    },
  )
})

test("spawn agents request carries per-agent account profiles", () => {
  assert.deepEqual(
    spawnAgentsRequest("session-1", [
      { provider: "codex", alias: "worker-1", accountProfile: "work" },
    ]),
    {
      SpawnAgents: {
        session_id: "session-1",
        agents: [
          {
            provider: "codex",
            account_profile: "work",
            alias: "worker-1",
            model: null,
            effort: null,
            execution_mode: null,
            permission_level: null,
            worktree_id: null,
            kernel_ref: null,
            worktree_placement: null,
          },
        ],
      },
    },
  )
})

test("spawn agents request rejects duplicate aliases before sending", () => {
  assert.throws(
    () =>
      spawnAgentsRequest("session-1", [
        { provider: "codex", alias: "Worker" },
        { provider: "codex", alias: " worker " },
      ]),
    /duplicate agent alias/,
  )
})

test("slice requests match kernel shapes", () => {
  assert.deepEqual(listSlicesRequest(), { ListSlices: null })
  assert.equal(
    Object.hasOwn(createSliceRequest({ name: "headless" }).CreateSlice, "display_backend"),
    false,
  )
  assert.deepEqual(
    createSliceRequest({
      name: "repo-dev",
      workspaceId: "/repo",
      worktreeId: "/repo",
      workspaceMount: "/repo",
      displayMode: "headed",
      displayBackend: "selkies",
      development: {
        kind: "source_projects",
        projects: [{
          projectId: "project-1",
          repositories: [
            { role: "primary", workspaceId: "/repo", worktreeId: "/repo" },
            { role: "supporting", workspaceId: "/support", worktreeId: null },
          ],
        }],
      },
    }),
    {
      CreateSlice: {
        name: "repo-dev",
        backend: "local_docker",
        os: "linux",
        display_mode: "headed",
        display_backend: "selkies",
        workspace_id: "/repo",
        worktree_id: "/repo",
        workspace_mount: "/repo",
        development: {
          kind: "source_projects",
          projects: [{
            projectId: "project-1",
            repositories: [
              { role: "primary", workspaceId: "/repo", worktreeId: "/repo" },
              { role: "supporting", workspaceId: "/support", worktreeId: null },
            ],
          }],
        },
        worker_kernel_ref: null,
        display_url: null,
        provider_auth: [],
        from_saved_state: null,
        base: null,
      },
    },
  )
  assert.deepEqual(getSliceDisplayEndpointRequest("slice-1"), {
    GetSliceDisplayEndpoint: { slice_ref: "slice-1" },
  })
  assert.deepEqual(getSliceDisplayEndpointRequest("slice-1", {
    sessionId: "session-1",
    attachmentId: "attachment-1",
    viewerPublicKey: "viewer-public-key",
  }), {
    GetSliceDisplayEndpoint: {
      slice_ref: "slice-1",
      session_id: "session-1",
      attachment_id: "attachment-1",
      viewer_public_key: "viewer-public-key",
    },
  })
  assert.deepEqual(getSliceLogsRequest("slice-1", 200), {
    GetSliceLogs: { slice_ref: "slice-1", tail_lines: 200 },
  })
  assert.deepEqual(listSliceAuditRequest("slice-1", 50), {
    ListSliceAudit: { slice_ref: "slice-1", limit: 50 },
  })
  assert.deepEqual(saveSliceStateRequest("slice-1", "restart_agents"), {
    SaveSliceState: { slice_ref: "slice-1", mode: "restart_agents" },
  })
  assert.deepEqual(saveSliceStateRequest("slice-1", "shutdown", "future_slices"), {
    SaveSliceState: { slice_ref: "slice-1", mode: "shutdown", scope: "future_slices" },
  })
  assert.deepEqual(stopSliceRequest("slice-1"), {
    StopSlice: { slice_ref: "slice-1" },
  })
  assert.deepEqual(startSliceProviderLoginRequest("slice-1", "codex"), {
    StartSliceProviderLogin: { slice_ref: "slice-1", provider: "codex" },
  })
  assert.deepEqual(setSliceProviderAuthAliasRequest("slice-1", "codex", "work"), {
    SetSliceProviderAuthAlias: { slice_ref: "slice-1", provider: "codex", alias: "work" },
  })
  assert.deepEqual(setSliceProviderAuthAliasRequest("slice-1", "codex", null), {
    SetSliceProviderAuthAlias: { slice_ref: "slice-1", provider: "codex", alias: null },
  })
  assert.deepEqual(removeSliceProviderAuthRequest("slice-1", "opencode"), {
    RemoveSliceProviderAuth: { slice_ref: "slice-1", provider: "opencode" },
  })
})

test("update agent profile request matches kernel agent profile shape", () => {
  assert.deepEqual(
    updateAgentProfileRequest({
      sessionId: "session-1",
      agentId: "agent-1",
      provider: "codex",
      accountProfile: "secondary",
      model: "demo-model-2",
      clearEffort: true,
    }),
    {
      UpdateAgentProfile: {
        session_id: "session-1",
        agent_id: "agent-1",
        provider: "codex",
        account_profile: "secondary",
        model: "demo-model-2",
        effort: null,
        clear_effort: true,
      },
    },
  )
})

test("update agent profile request omits an unspecified account profile", () => {
  assert.deepEqual(
    updateAgentProfileRequest({
      sessionId: "session-1",
      agentId: "agent-1",
      model: "demo-model-4luna",
    }),
    {
      UpdateAgentProfile: {
        session_id: "session-1",
        agent_id: "agent-1",
        provider: null,
        model: "demo-model-4luna",
        effort: null,
        clear_effort: false,
      },
    },
  )
})

test("update agent substitutes request includes kernel and worktree target", () => {
  assert.deepEqual(
    updateAgentSubstitutesRequest({
      sessionId: "session-1",
      agentId: "agent-1",
      action: {
        Add: {
          provider: "codex",
          model: "demo-model-2",
          variant: "medium",
          kernel_id: "kernel-local",
          worktree_id: "/repo/sub",
        },
      },
    }),
    {
      UpdateAgentSubstitutes: {
        session_id: "session-1",
        agent_id: "agent-1",
        action: {
          Add: {
            provider: "codex",
            model: "demo-model-2",
            variant: "medium",
            kernel_id: "kernel-local",
            worktree_id: "/repo/sub",
          },
        },
      },
    },
  )
})

test("update agent substitutes request carries the account-bound substitute profile at protocol 272", () => {
  assert.equal(accountBoundSubstitutesMinimumProtocolVersion, 274)
  assert.equal(kernelSupportsAccountBoundSubstitutes(274), true)
  assert.equal(kernelSupportsAccountBoundSubstitutes(273), false)
  assert.equal(kernelSupportsAccountBoundSubstitutes(null), false)
  assert.deepEqual(
    updateAgentSubstitutesRequest({
      sessionId: "session-1",
      agentId: "agent-1",
      action: {
        Add: {
          provider: "codex",
          model: "demo-model-2",
          variant: "medium",
          account_profile: "work",
          kernel_id: "kernel-local",
          worktree_id: "/repo/sub",
        },
      },
    }),
    {
      UpdateAgentSubstitutes: {
        session_id: "session-1",
        agent_id: "agent-1",
        action: {
          Add: {
            provider: "codex",
            model: "demo-model-2",
            variant: "medium",
            account_profile: "work",
            kernel_id: "kernel-local",
            worktree_id: "/repo/sub",
          },
        },
      },
    },
  )

  const add = updateAgentSubstitutesRequest({
    sessionId: "session-1",
    agentId: "agent-1",
    action: { Add: { provider: "codex", model: "demo-model-2" } },
  }).UpdateAgentSubstitutes as { action: { Add: Record<string, unknown> } }
  assert.equal("account_profile" in add.action.Add, false)
})

test("ordered substitute management is gated to protocol 286", () => {
  assert.equal(orderedSubstitutesMinimumProtocolVersion, 286)
  assert.equal(kernelSupportsOrderedSubstitutes(286), true)
  assert.equal(kernelSupportsOrderedSubstitutes(285), false)
  assert.equal(kernelSupportsOrderedSubstitutes(null), false)
  assert.deepEqual(updateAgentSubstitutesRequest({
    sessionId: "session-1",
    agentId: "agent-1",
    action: { Move: { from_index: 2, to_index: 0 } },
  }), {
    UpdateAgentSubstitutes: {
      session_id: "session-1",
      agent_id: "agent-1",
      action: { Move: { from_index: 2, to_index: 0 } },
    },
  })
})

test("recall search requests match kernel shape", () => {
  assert.deepEqual(
    queryRecallRequest({ sessionId: "session-1", beforeSequence: 42, limit: 10 }),
    {
      QueryRecall: {
        session_id: "session-1",
        agent_id: null,
        provider: null,
        model: null,
        workflow_id: null,
        machine_id: null,
        repo_root: null,
        worktree_path: null,
        kind: null,
        text: null,
        after_sequence: null,
        before_sequence: 42,
        limit: 10,
      },
    },
  )
  assert.deepEqual(
    searchRecallRequest("failing build", {
      sessionId: "session-1",
      agentId: "agent-1",
      provider: "codex",
      model: "demo-model-1",
      kind: "provider_output",
      limit: 50,
    }),
    {
      SearchRecall: {
        query: "failing build",
        session_id: "session-1",
        agent_id: "agent-1",
        provider: "codex",
        model: "demo-model-1",
        workflow_id: null,
        machine_id: null,
        repo_root: null,
        worktree_path: null,
        kind: "provider_output",
        after_sequence: null,
        limit: 50,
      },
    },
  )
})

test("semantic recall search request matches kernel shape", () => {
  assert.deepEqual(
    semanticSearchRecallRequest("why did tests fail", { sessionId: "session-1", limit: 20, mode: "agent", cursor: "cursor-1" }),
    {
      SemanticSearchRecall: {
        query: "why did tests fail",
        mode: "agent",
        session_id: "session-1",
        agent_id: null,
        provider: null,
        model: null,
        workflow_id: null,
        machine_id: null,
        repo_root: null,
        worktree_path: null,
        kind: null,
        cursor: "cursor-1",
        limit: 20,
      },
    },
  )
})

test("session lifecycle requests match kernel shape", () => {
  assert.deepEqual(
    endSessionRequest("session-1"),
    {
      EndSession: {
        session_id: "session-1",
      },
    },
  )
  assert.deepEqual(
    deleteSessionRequest("session-1", "/repo"),
    {
      DeleteSession: {
        session_ref: "session-1",
        workspace_id: "/repo",
      },
    },
  )
})

test("metaagent task lifecycle requests match kernel shape", () => {
  assert.deepEqual(
    updateMetaagentTaskRequest("session-1", "meta-1", {
      taskMarkdown: "# Task",
      planMarkdown: "- Plan",
    }),
    {
      UpdateMetaagentTask: {
        session_id: "session-1",
        metaagent_id: "meta-1",
        task_markdown: "# Task",
        plan_markdown: "- Plan",
      },
    },
  )
  assert.deepEqual(
    pauseMetaagentTaskRequest("session-1", "meta-1"),
    {
      PauseMetaagentTask: {
        session_id: "session-1",
        metaagent_id: "meta-1",
      },
    },
  )
  assert.deepEqual(
    resumeMetaagentTaskRequest("session-1", "meta-1"),
    {
      ResumeMetaagentTask: {
        session_id: "session-1",
        metaagent_id: "meta-1",
      },
    },
  )
  assert.deepEqual(
    abortMetaagentTaskRequest("session-1", "meta-1", "done"),
    {
      AbortMetaagentTask: {
        session_id: "session-1",
        metaagent_id: "meta-1",
        reason: "done",
      },
    },
  )
})

test("remote machine requests match kernel shape", () => {
  assert.deepEqual(listRemoteMachinesRequest(), {
    ListRemoteMachines: null,
  })
  assert.deepEqual(listRemoteMachineKernelsRequest("worker-machine"), {
    ListRemoteMachineKernels: {
      machine_ref: "worker-machine",
    },
  })
  assert.deepEqual(approveRemoteMachineRequest("worker-machine"), {
    ApproveRemoteMachine: {
      machine_ref: "worker-machine",
    },
  })
  assert.deepEqual(forgetRemoteMachineRequest("worker-machine"), {
    ForgetRemoteMachine: {
      machine_ref: "worker-machine",
    },
  })
  assert.deepEqual(renameRemoteMachineRequest("worker-machine", "builder"), {
    RenameRemoteMachine: {
      machine_ref: "worker-machine",
      alias: "builder",
    },
  })
})

// the kernel reserves agent-<n> for agent identities, so Create agent stopped working on its default alias.
test("spawn requests never send an alias in the kernel's reserved agent identity form", () => {
  const spawn = (alias: string | null) => (spawnAgentRequest("session-1", "codex", alias).SpawnAgent as { alias: string | null }).alias
  assert.equal(spawn("agent-3"), null)
  assert.equal(spawn(" Agent-12 "), null)
  assert.equal(spawn(`agent-${"a".repeat(32)}`), null)
  assert.equal(spawn("peer"), "peer")
  assert.equal(spawn("agent-reviewer"), "agent-reviewer")
  assert.equal(spawn(""), null)
  const batch = spawnAgentsRequest("session-1", [{ alias: "agent-2" }, { alias: "agent-2" }, { alias: "builder" }])
  assert.deepEqual(batch.SpawnAgents.agents.map((agent) => agent.alias), [null, null, "builder"])
})

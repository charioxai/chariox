import {
  acquireAgentAppReplica,
  appendCloudPublicationDeploymentLogs,
  assert,
  baseConfig,
  buildServer,
  clearAgentAppEffectStoresForTests,
  clearAgentAppReplicaPoolsForTests,
  collectPublicationTraceEvents,
  createPublicationTraceStreamState,
  createServer,
  findWorkflowRunByInvocationRequestId,
  firstSetCookieValue,
  invokePublicationInput,
  join,
  loadPublicationConfigFromKernel,
  loadPublicationPackageConfig,
  mkdir,
  mkdtemp,
  promptFromInvocationInput,
  providerCatalogResponse,
  publicationConfigFromKernelRecord,
  publicationConfigFromPackage,
  publicationForAgentAppInvocation,
  publicationInvocationEnvelope,
  publishedHttpConfig,
  readFile,
  registerCloudPublicationDeploymentBackend,
  releaseAgentAppReplicaInvocation,
  rememberAgentAppInvocationRoute,
  rm,
  setOptionalEnv,
  test,
  tmpdir,
  visibleWorkflowRun,
  waitForCondition,
  writeDeploymentContractFixture,
  writeFile,
  type WorkflowPublicationConfig,
} from "../index.test-support.js"
import { publicationTakesRequests } from "../publication-config.js"
import { LOCAL_DAEMON_PROTOCOL_VERSION } from "@chariox/kernel-client/kernel-types"

test("GET /health returns an ok status payload", async () => {
  const { app } = buildServer(baseConfig, {
    invokeWorkflow: async () => ({ accepted: true }),
  })

  try {
    const response = await app.inject({ method: "GET", url: "/health" })

    assert.equal(response.statusCode, 200)
    assert.deepEqual(response.json(), {
      status: "ok",
      package: { materialized: true, package_root: null, missing_files: [] },
      provider_readiness: [],
    })
  } finally {
    await app.close()
  }
})

test("GET /health reports package materialization and provider readiness", async () => {
  const root = await mkdtemp(join(tmpdir(), "chariox-server-publication-health-"))
  await writeFile(join(root, "publication.json"), JSON.stringify({ schema_version: 1 }))
  await writeFile(join(root, "workflow.snapshot.json"), JSON.stringify({
    schema_version: 1,
    source_session: { id: "source-session-1" },
    workflow: { id: "workflow-1", nodes: [] },
    endpoint: { id: "endpoint-1" },
    agents: [{ id: "agent-1", provider: "codex", model: "gpt-5.2" }],
  }))
  await writeFile(join(root, "requirements.json"), JSON.stringify({ schema_version: 1 }))
  const { app } = buildServer({
    ...baseConfig,
    package_root: root,
  }, {
    invokeWorkflow: async () => ({ accepted: true }),
    getProviderReadiness: async () => [{
      provider: "codex",
      status: "provider_ready",
      ready: true,
      cli: { available: true, command: "codex", version: "codex 1.0.0" },
      auth: { status: "provider_ready", account_profile: "codex@example.test" },
    }],
  })

  try {
    const response = await app.inject({ method: "GET", url: "/health" })

    assert.equal(response.statusCode, 200)
    assert.deepEqual(response.json(), {
      status: "ok",
      package: { materialized: true, package_root: root, missing_files: [] },
      provider_readiness: [{
        provider: "codex",
        status: "provider_ready",
        ready: true,
        cli: { available: true, command: "codex", version: "codex 1.0.0" },
        auth: { status: "provider_ready", account_profile: "codex@example.test" },
      }],
    })
  } finally {
    await app.close()
    await rm(root, { recursive: true, force: true })
  }
})

test("GET /health treats the explicitly enabled development provider stub as internally ready", async () => {
  const root = await mkdtemp(join(tmpdir(), "chariox-server-publication-dev-stub-health-"))
  const previousDevStub = process.env.CHARIOX_PROVIDER_DEV_STUB
  await writeFile(join(root, "publication.json"), JSON.stringify({ schema_version: 1 }))
  await writeFile(join(root, "workflow.snapshot.json"), JSON.stringify({
    schema_version: 1,
    source_session: { id: "source-session-1" },
    workflow: { id: "workflow-1", nodes: [] },
    endpoint: { id: "endpoint-1" },
    agents: [{ id: "agent-1", provider: "dev-stub", model: "default" }],
  }))
  await writeFile(join(root, "requirements.json"), JSON.stringify({ schema_version: 1 }))
  setOptionalEnv("CHARIOX_PROVIDER_DEV_STUB", "1")
  const { app } = buildServer({
    ...baseConfig,
    package_root: root,
  }, {
    invokeWorkflow: async () => ({ accepted: true }),
  })

  try {
    const response = await app.inject({ method: "GET", url: "/health" })

    assert.equal(response.statusCode, 200)
    assert.deepEqual(response.json().provider_readiness, [{
      provider: "dev-stub",
      status: "provider_ready",
      ready: true,
      cli: { available: true, command: "internal:dev-stub", version: null },
      auth: { status: "provider_ready", account_profile: "development-stub" },
    }])
  } finally {
    await app.close()
    setOptionalEnv("CHARIOX_PROVIDER_DEV_STUB", previousDevStub)
    await rm(root, { recursive: true, force: true })
  }
})

test("GET /health collapses provider runtime aliases before readiness probing", async () => {
  const root = await mkdtemp(join(tmpdir(), "chariox-server-publication-provider-alias-health-"))
  const previousClaudeBin = process.env.CHARIOX_CLAUDE_BIN
  await writeFile(join(root, "publication.json"), JSON.stringify({ schema_version: 1 }))
  await writeFile(join(root, "workflow.snapshot.json"), JSON.stringify({
    schema_version: 1,
    source_session: { id: "source-session-1" },
    workflow: { id: "workflow-1", nodes: [] },
    endpoint: { id: "endpoint-1" },
    agents: [
      { id: "agent-1", provider: "claude-headless", model: "claude-sonnet-4-6" },
      { id: "agent-2", provider: "claude-p", model: "claude-sonnet-4-6" },
    ],
  }))
  await writeFile(join(root, "requirements.json"), JSON.stringify({ schema_version: 1 }))
  const missingClaudeBin = join(root, "missing-claude")
  setOptionalEnv("CHARIOX_CLAUDE_BIN", missingClaudeBin)
  const { app } = buildServer({
    ...baseConfig,
    package_root: root,
  }, {
    invokeWorkflow: async () => ({ accepted: true }),
  })

  try {
    const response = await app.inject({ method: "GET", url: "/health" })

    assert.equal(response.statusCode, 200)
    assert.deepEqual(response.json().provider_readiness, [{
      provider: "claude",
      status: "provider_cli_missing",
      ready: false,
      cli: { available: false, command: missingClaudeBin, version: null },
      auth: { status: "provider_auth_unknown" },
      error: "claude CLI was not found",
    }])
  } finally {
    await app.close()
    setOptionalEnv("CHARIOX_CLAUDE_BIN", previousClaudeBin)
    await rm(root, { recursive: true, force: true })
  }
})

test("MP-08/MP-11 GET /health reads saved accounts without paid verification", async () => {
  const root = await mkdtemp(join(tmpdir(), "chariox-server-publication-account-health-"))
  await writeFile(join(root, "publication.json"), JSON.stringify({ schema_version: 1 }))
  await writeFile(join(root, "workflow.snapshot.json"), JSON.stringify({
    schema_version: 1,
    source_session: { id: "source-session-1" },
    workflow: { id: "workflow-1", nodes: [] },
    endpoint: { id: "endpoint-1" },
    agents: [
      { id: "agent-1", provider: "claude", account_profile: "claude-team" },
      { id: "agent-2", provider: "claude-headless", account_profile: "claude-personal" },
      { id: "agent-3", provider: "claude-p", account_profile: "claude-team" },
    ],
  }))
  await writeFile(join(root, "requirements.json"), JSON.stringify({ schema_version: 1 }))
  const requests: Record<string, unknown>[] = []
  let closed = false
  const { app } = buildServer({
    ...baseConfig,
    package_root: root,
  }, {
    invokeWorkflow: async () => ({ accepted: true }),
    getProviderCliStatus: async (command) => ({ available: true, command, version: "claude 1.0.0" }),
    createProviderReadinessClient: () => ({
      send: async (request) => {
        requests.push(request)
        const accountProfile = (request.GetProviderAccountProfile as { account_profile?: string })?.account_profile
        return {
          ProviderAccountProfile: {
            profile: {
              auth_state: accountProfile === "default" ? "expired" : "authenticated",
              profile_id: accountProfile,
            },
          },
        }
      },
      close: async () => { closed = true },
    }),
  })

  try {
    const response = await app.inject({ method: "GET", url: "/health" })

    assert.equal(response.statusCode, 200)
    assert.deepEqual(requests, [
      { GetProviderAccountProfile: { provider: "claude", account_profile: "claude-personal" } },
      { GetProviderAccountProfile: { provider: "claude", account_profile: "claude-team" } },
    ])
    assert.deepEqual(response.json().provider_readiness.map((readiness: Record<string, unknown>) => ({
      provider: readiness.provider,
      status: readiness.status,
      auth: readiness.auth,
    })), [
      {
        provider: "claude",
        status: "provider_ready",
        auth: { status: "provider_ready", account_profile: "claude-personal" },
      },
      {
        provider: "claude",
        status: "provider_ready",
        auth: { status: "provider_ready", account_profile: "claude-team" },
      },
    ])
    assert.equal(closed, true)
  } finally {
    await app.close()
    await rm(root, { recursive: true, force: true })
  }
})

test("MP-08/MP-11 publication health rejects saved missing and failed authentication", async () => {
  const root = await mkdtemp(join(tmpdir(), "chariox-server-saved-auth-"))
  await writeFile(join(root, "publication.json"), "{}")
  await writeFile(join(root, "requirements.json"), "{}")
  try {
    for (const provider of ["claude", "codex", "opencode"]) {
      await writeFile(join(root, "workflow.snapshot.json"), JSON.stringify({
        agents: [{ provider, account_profile: "saved-account" }],
      }))
      for (const authState of ["not_configured", "error", "expired", "authenticated"]) {
        const requests: Record<string, unknown>[] = []
        const { app } = buildServer({ ...baseConfig, package_root: root }, {
          invokeWorkflow: async () => ({ accepted: true }),
          getProviderCliStatus: async (command) => ({ available: true, command, version: "fixture" }),
          createProviderReadinessClient: () => ({
            send: async (request) => {
              requests.push(request)
              return { ProviderAccountProfile: { profile: {
                auth_state: authState, profile_id: "saved-account",
              } } }
            },
          }),
        })
        try {
          for (const url of ["/health", "/.well-known/chariox/publication/status"]) {
            const response = await app.inject({ method: "GET", url })
            assert.equal(response.statusCode, 200)
            const [readiness] = response.json().provider_readiness
            const ready = authState === "authenticated"
            assert.equal(readiness.ready, ready, `${provider}/${authState}/${url}`)
            assert.equal(readiness.status, ready ? "provider_ready" : "provider_auth_expired")
            assert.equal(readiness.auth.status, readiness.status)
          }
          assert.deepEqual(requests, Array(2).fill({
            GetProviderAccountProfile: { provider, account_profile: "saved-account" },
          }))
        } finally {
          await app.close()
        }
      }
    }
  } finally {
    await rm(root, { recursive: true, force: true })
  }
})

test("GET publication status reports runtime binding", async () => {
  const { app } = buildServer({
    ...baseConfig,
    source_session_id: "source-session-1",
    transport: "human_http",
    methods: ["GET", "POST"],
    route: "/",
    mode: "async",
  }, {
    invokeWorkflow: async () => ({ accepted: true }),
  })

  try {
    const response = await app.inject({
      method: "GET",
      url: "/.well-known/chariox/publication/status",
    })

    assert.equal(response.statusCode, 200)
    assert.deepEqual(response.json(), {
      status: "running",
      publication_id: "pub-test",
      runtime_session_id: "session-1",
      source_session_id: "source-session-1",
      workflow_ref: "workflow-1",
      endpoint_ref: "endpoint-1",
      hook_id: null,
      queue_ref: "default",
      transport: "human_http",
      mode: "async",
      route: "/",
      methods: ["GET", "POST"],
      package: { materialized: true, package_root: null, missing_files: [] },
      provider_readiness: [],
    })
  } finally {
    await app.close()
  }
})

test("GET publication status includes runtime watchdog and latest output details", async () => {
  const { app } = buildServer({
    ...baseConfig,
    transport: "human_http",
  }, {
    getPublicationStatusDetails: async () => ({
      runtime: { reachable: true },
      watchdog_count: 1,
      watchdogs: [{
        id: "watchdog-1",
        workflow_id: "workflow-1",
        endpoint_id: "endpoint-1",
        enabled: true,
        interval_seconds: 5,
        invocation_prompt: "scheduled prompt",
        policy: "queue",
        wakeups_executed: 1,
        next_run_at_ms: 1000,
        last_run_at_ms: 900,
        last_status: "started",
        last_error: null,
        last_workflow_run_id: "run-1",
        pending_run: false,
        created_at_ms: 0,
        updated_at_ms: 900,
      }],
      latest_run: {
        id: "run-1",
        status: "Completed",
        workflow_id: "workflow-1",
        endpoint_id: "endpoint-1",
        created_at_ms: 800,
        completed_at_ms: 950,
        publication_invocation: null,
        final_output: { message: "{\"value\":1842}" },
      },
      recent_runs: [{
        id: "run-1",
        status: "Completed",
        workflow_id: "workflow-1",
        endpoint_id: "endpoint-1",
        created_at_ms: 800,
        completed_at_ms: 950,
        publication_invocation: null,
        final_output: { message: "{\"value\":1842}" },
      }],
      latest_output: {
        kind: "final",
        message: "{\"value\":1842}",
        artifacts: [],
      },
    }),
  })

  try {
    const response = await app.inject({
      method: "GET",
      url: "/.well-known/chariox/publication/status",
    })

    assert.equal(response.statusCode, 200)
    assert.deepEqual(response.json(), {
      status: "running",
      publication_id: "pub-test",
      runtime_session_id: "session-1",
      source_session_id: null,
      workflow_ref: "workflow-1",
      endpoint_ref: "endpoint-1",
      hook_id: null,
      queue_ref: "default",
      transport: "human_http",
      mode: "sync",
      route: "/*",
      methods: ["GET", "POST"],
      package: { materialized: true, package_root: null, missing_files: [] },
      provider_readiness: [],
      runtime: { reachable: true },
      watchdog_count: 1,
      watchdogs: [{
        id: "watchdog-1",
        workflow_id: "workflow-1",
        endpoint_id: "endpoint-1",
        enabled: true,
        interval_seconds: 5,
        invocation_prompt: "scheduled prompt",
        policy: "queue",
        wakeups_executed: 1,
        next_run_at_ms: 1000,
        last_run_at_ms: 900,
        last_status: "started",
        last_error: null,
        last_workflow_run_id: "run-1",
        pending_run: false,
        created_at_ms: 0,
        updated_at_ms: 900,
      }],
      latest_run: {
        id: "run-1",
        status: "Completed",
        workflow_id: "workflow-1",
        endpoint_id: "endpoint-1",
        created_at_ms: 800,
        completed_at_ms: 950,
        publication_invocation: null,
        final_output: { message: "{\"value\":1842}" },
      },
      recent_runs: [{
        id: "run-1",
        status: "Completed",
        workflow_id: "workflow-1",
        endpoint_id: "endpoint-1",
        created_at_ms: 800,
        completed_at_ms: 950,
        publication_invocation: null,
        final_output: { message: "{\"value\":1842}" },
      }],
      latest_output: {
        kind: "final",
        message: "{\"value\":1842}",
        artifacts: [],
      },
    })
  } finally {
    await app.close()
  }
})

test("schedule-only publication exposes status without ingress routes", async () => {
  let invocations = 0
  const { app } = buildServer({
    publication_id: "pub-schedule-only",
    session_id: "session-1",
    workflow_ref: "workflow-1",
    endpoint_ref: "endpoint-1",
    queue_ref: "default",
    transport: "schedule_only",
  }, {
    invokeWorkflow: async () => {
      invocations += 1
      return { accepted: true, workflow_run: { id: "run-schedule", status: "Running" } }
    },
  })

  try {
    const status = await app.inject({
      method: "GET",
      url: "/.well-known/chariox/publication/status",
    })
    assert.equal(status.statusCode, 200)
    const statusPayload = status.json()
    assert.equal(statusPayload.transport, "schedule_only")
    assert.equal(statusPayload.route, undefined)
    assert.equal(statusPayload.methods, undefined)
    assert.equal(statusPayload.mode, undefined)

    const root = await app.inject({ method: "GET", url: "/" })
    assert.equal(root.statusCode, 404)
    const route = await app.inject({ method: "GET", url: "/prompt/hello" })
    assert.equal(route.statusCode, 404)
    const formInvoke = await app.inject({
      method: "POST",
      url: "/.well-known/chariox/publication/human-http/invoke",
      payload: { input: { prompt: "hello" } },
    })
    assert.equal(formInvoke.statusCode, 404)
    assert.equal(invocations, 0)
  } finally {
    await app.close()
  }
})

test("an App-event trigger's gateway takes no requests and registers no endpoint", async () => {
  const config = publicationConfigFromKernelRecord({
    id: "pub-events",
    session_id: "session-1",
    workflow_id: "workflow-1",
    endpoint_id: "endpoint-1",
    kind: "event_based",
    transport: null,
    enabled: true,
    created_by_user_id: "local",
    created_at_ms: 0,
    updated_at_ms: 0,
  }, "ws://kernel")
  assert.equal(config.kind, "event_based")
  assert.equal(config.route, undefined)
  assert.equal(config.methods, undefined)
  assert.equal(config.mode, undefined)
  assert.equal(publicationTakesRequests(config), false)
  // An exported App-event package names the transport itself.
  assert.equal(publicationTakesRequests({ transport: "event_based" }), false)

  let invocations = 0
  const { app } = buildServer(config, {
    invokeWorkflow: async () => {
      invocations += 1
      return { accepted: true, workflow_run: { id: "run-event", status: "Running" } }
    },
  })
  try {
    const status = await app.inject({ method: "GET", url: "/.well-known/chariox/publication/status" })
    assert.equal(status.statusCode, 200)
    assert.equal(status.json().route, undefined)
    assert.equal(status.json().transport, "event_based")
    assert.equal((await app.inject({ method: "GET", url: "/" })).statusCode, 404)
    assert.equal((await app.inject({ method: "POST", url: "/", payload: { prompt: "hello" } })).statusCode, 404)
    assert.equal(invocations, 0)
  } finally {
    await app.close()
  }
})

test("gateway maps kernel-owned publication records to runtime config", async () => {
  const config = publicationConfigFromKernelRecord({
    id: "pub-1",
    session_id: "session-1",
    workflow_id: "workflow-1",
    endpoint_id: "endpoint-1",
    alias: "public_qa",
    enabled: true,
    route: "/qa",
    methods: ["POST", "PUT"],
    parser: { kind: "regex", source: "path", pattern: "^/qa/(?<task>.+)$" },
    input_schema: { type: "object", required: ["task"] },
    mode: "async",
    created_by_user_id: "local",
    created_at_ms: 0,
    updated_at_ms: 0,
  }, "ws://kernel")

  assert.deepEqual(config, {
    publication_id: "pub-1",
    session_id: "session-1",
    workflow_ref: "workflow-1",
    workflow_name: "public_qa",
    endpoint_ref: "endpoint-1",
    queue_ref: "default",
    kernel_endpoint: "ws://kernel",
    route: "/qa",
    methods: ["POST"],
    parser: { kind: "regex", source: "path", pattern: "^/qa/(?<task>.+)$" },
    input_schema: { type: "object", required: ["task"] },
    mode: "async",
  })
})

test("gateway defaults publication runtime config to HTTP V1", async () => {
  const config = publicationConfigFromKernelRecord({
    id: "pub-http",
    session_id: "session-1",
    workflow_id: "workflow-1",
    endpoint_id: "endpoint-1",
    alias: "http",
    enabled: true,
    transport: { kind: "human_http" },
    created_by_user_id: "local",
    created_at_ms: 0,
    updated_at_ms: 0,
  }, "ws://kernel")
  assert.equal(config.route, "/")
  assert.deepEqual(config.methods, ["GET", "POST"])
  assert.deepEqual(config.parser, { kind: "query_params" })
  assert.equal(config.mode, "async")
})

test("gateway can load publication config from kernel lookup", async () => {
  const requests: Record<string, unknown>[] = []
  const config = await loadPublicationConfigFromKernel("session-1", "pub-1", "ws://kernel", {
    send: async (request) => {
      requests.push(request)
      return {
        WorkflowPublication: {
          publication: {
            id: "pub-1",
            session_id: "session-1",
            workflow_id: "workflow-1",
            endpoint_id: "endpoint-1",
            enabled: true,
            route: "/qa",
            methods: ["GET"],
            parser: { kind: "json" },
            mode: "sync",
            created_by_user_id: "local",
            created_at_ms: 0,
            updated_at_ms: 0,
          },
        },
      }
    },
  })

  assert.deepEqual(requests, [
    { GetWorkflowPublication: { session_id: "session-1", publication_ref: "pub-1" } },
    {
      AttachToSession: {
        session_id: "session-1",
        client_id: `chariox-publication-gateway-${process.pid}-pub-1-session-1`,
        capability_level: "FullTerminal",
      },
    },
  ])
  assert.equal(config.publication_id, "pub-1")
  assert.equal(config.workflow_ref, "workflow-1")
  assert.equal(config.endpoint_ref, "endpoint-1")
  assert.deepEqual(config.methods, ["GET"])
})

test("gateway maps exported publication packages to runtime config", async () => {
  const config = publicationConfigFromPackage({
    schema_version: 1,
    package_version: 4,
    publication_id: "pub-1",
    source_session_id: "session-1",
    workflow_id: "workflow-1",
    deployment_contract: { path: "deployment-contract.json", schema_version: 1 },
    hooks: [{
      id: "hook-human",
      transport: "human_http",
      endpoint_id: "endpoint-1",
      route: "/*",
      methods: ["GET", "PATCH"],
      parser: { kind: "regex", source: "path", pattern: "^/(?<prompt>.+)$" },
      input_schema: { type: "object", required: ["prompt"] },
      mode: "async",
    }],
  }, {
    schema_version: 1,
    source_session: {
      id: "session-1",
      workspace_id: "/repo",
      worktree_id: "/repo",
    },
    workflow: {
      id: "workflow-1",
      alias: null,
      nodes: [{ id: "node-1", agent_id: "agent-1" }],
      edges: [],
      endpoints: [{ id: "endpoint-1", alias: null, entry_node_id: "node-1" }],
    },
    endpoint: { id: "endpoint-1", alias: null, entry_node_id: "node-1" },
  }, "ws://kernel")

  assert.deepEqual(config, {
    publication_id: "pub-1",
    session_id: "session-1",
    source_session_id: "session-1",
    workflow_ref: "workflow-1",
    endpoint_ref: "endpoint-1",
    hook_id: "hook-human",
    queue_ref: "default",
    kernel_endpoint: "ws://kernel",
    transport: "human_http",
    route: "/*",
    methods: ["GET"],
    parser: { kind: "regex", source: "path", pattern: "^/(?<prompt>.+)$" },
    input_schema: { type: "object", required: ["prompt"] },
    mode: "async",
  })
})

test("gateway loads publication package directories", async () => {
  const root = await mkdtemp(join(tmpdir(), "chariox-server-publication-package-"))
  try {
    await writeFile(join(root, "publication.json"), JSON.stringify({
      schema_version: 1,
      package_version: 4,
      publication_id: "pub-1",
      source_session_id: "session-1",
      workflow_id: "workflow-1",
      deployment_contract: { path: "deployment-contract.json", schema_version: 1 },
      default_bindings_path: "bindings.local.json",
      hooks: [{
        id: "hook-1",
        transport: "human_http",
        endpoint_id: "endpoint-1",
        route: "/*",
        methods: ["GET"],
        parser: { kind: "regex", source: "path", pattern: "^/(?<prompt>.+)$" },
      }],
    }))
    await writeDeploymentContractFixture(root, "pub-1")
    await writeFile(join(root, "workflow.snapshot.json"), JSON.stringify({
      schema_version: 1,
      source_session: {
        id: "session-1",
        workspace_id: "/repo",
        worktree_id: "/repo",
      },
      workflow: {
        id: "workflow-1",
        alias: null,
        nodes: [{ id: "node-1", agent_id: "agent-1" }],
        edges: [],
        endpoints: [{ id: "endpoint-1", entry_node_id: "node-1" }],
      },
      endpoint: { id: "endpoint-1", entry_node_id: "node-1" },
      agents: [{
        id: "agent-1",
        agent_ref: "agent-ref-1",
        session_id: "session-1",
        alias: null,
        provider: "codex",
        model: null,
        worktree_id: "/repo",
        state: "Idle",
        is_processing: false,
        grid_row: 0,
        grid_col: 0,
        grid_row_span: 1,
        grid_col_span: 1,
        created_at_ms: 0,
        last_activity_at_ms: 0,
      }],
    }))

    const config = await loadPublicationPackageConfig(root, { kernelEndpoint: "ws://kernel" })

    assert.equal(config.publication_id, "pub-1")
    assert.equal(config.session_id, "session-1")
    assert.equal(config.workflow_ref, "workflow-1")
    assert.equal(config.endpoint_ref, "endpoint-1")
    assert.equal(config.kernel_endpoint, "ws://kernel")
  } finally {
    await rm(root, { recursive: true, force: true })
  }
})

test("gateway requires a valid deployment contract for package v4", async () => {
  const root = await mkdtemp(join(tmpdir(), "chariox-server-publication-contract-"))
  try {
    await writeFile(join(root, "publication.json"), JSON.stringify({
      schema_version: 1,
      package_version: 4,
      publication_id: "pub-1",
      source_session_id: "session-1",
      workflow_id: "workflow-1",
      deployment_contract: { path: "deployment-contract.json", schema_version: 1 },
      hooks: [{
        id: "hook-1",
        transport: "human_http",
        endpoint_id: "endpoint-1",
      }],
    }))
    await writeFile(join(root, "workflow.snapshot.json"), JSON.stringify({
      schema_version: 1,
      source_session: { id: "session-1", workspace_id: "/repo", worktree_id: "/repo" },
      workflow: {
        id: "workflow-1",
        nodes: [{ id: "node-1", agent_id: "agent-1" }],
        edges: [],
        endpoints: [{ id: "endpoint-1", entry_node_id: "node-1" }],
      },
      endpoint: { id: "endpoint-1", entry_node_id: "node-1" },
      agents: [],
    }))

    await assert.rejects(
      loadPublicationPackageConfig(root, { kernelEndpoint: "ws://kernel" }),
      /deployment-contract\.json/,
    )
    const digest = `sha256:${"a".repeat(64)}`
    const deploymentContract = {
      schema_version: 1,
      package_id: digest,
      artifact: {
        content_digest: digest,
        digest_algorithm: "sha256",
        digest_scope: "package_files_excluding_deployment_contract",
      },
      source: {
        publication_id: "pub-1",
        session_id: "session-1",
        workflow_id: "workflow-1",
        endpoint_id: "endpoint-1",
        creator_user_id: "user-1",
        captured_at_ms: 1,
      },
      compatibility: {
        package_version: 4,
        minimum_kernel_version: "0.1.0",
        minimum_local_daemon_protocol_version: LOCAL_DAEMON_PROTOCOL_VERSION,
      },
      routes: [{ id: "hook-1" }],
      provider_requirements: [],
      credential_slots: [],
      configuration: [],
      capabilities: {
        extensions: [],
        network: {
          policy_version: 1,
          default_action: "deny",
          destinations: [],
          provider_access: [],
        },
      },
      resources: {},
      presentation: {},
      signatures: [],
    }
    await writeFile(join(root, "deployment-contract.json"), JSON.stringify(deploymentContract))

    const config = await loadPublicationPackageConfig(root, { kernelEndpoint: "ws://kernel" })
    assert.equal(config.publication_id, "pub-1")

    const unsupportedProtocolVersion = LOCAL_DAEMON_PROTOCOL_VERSION + 1
    deploymentContract.compatibility.minimum_local_daemon_protocol_version = unsupportedProtocolVersion
    await writeFile(join(root, "deployment-contract.json"), JSON.stringify(deploymentContract))
    await assert.rejects(
      loadPublicationPackageConfig(root, { kernelEndpoint: "ws://kernel" }),
      new RegExp(`requires local daemon protocol version ${unsupportedProtocolVersion}, but target runtime supports ${LOCAL_DAEMON_PROTOCOL_VERSION}`),
    )
  } finally {
    await rm(root, { recursive: true, force: true })
  }
})

test("publication viewer shows error on failed, ends quietly on stopped, and shows dot on running", async () => {
  const { Script, createContext } = await import("node:vm")
  const { app } = buildServer({
    ...baseConfig,
    transport: "human_http",
    route: "/intake",
  }, {
    invokeWorkflow: async () => ({ accepted: true }),
  })
  try {
    const response = await app.inject({ method: "GET", url: "/" })
    assert.equal(response.statusCode, 200)
    const scripts = [...response.body.matchAll(/<script>([\s\S]*?)<\/script>/g)].map(match => match[1]!)
    assert.ok(scripts.length >= 1, "publication viewer page must embed config and runtime script")

    const makeElement = (initialHidden = false) => {
      const attrs = new Map<string, string>()
      return {
        hidden: initialHidden,
        textContent: "",
        value: "",
        dataset: {} as Record<string, string>,
        style: {} as Record<string, string>,
        classList: { add: () => {}, remove: () => {}, toggle: () => {} },
        setAttribute: (name: string, value: string) => { attrs.set(name, String(value)) },
        getAttribute: (name: string) => attrs.get(name) ?? null,
        removeAttribute: (name: string) => { attrs.delete(name) },
        addEventListener: () => {},
        querySelector: () => null,
        querySelectorAll: () => [],
        replaceChildren: () => {},
        append: () => {},
        remove: () => {},
      }
    }

    const runViewerWithStatus = async (status: string) => {
      const elements: Record<string, ReturnType<typeof makeElement>> = {
        ".publication-viewer": makeElement(false),
        "#run-state": makeElement(true),
        "#status": makeElement(false),
        "#run-dot": makeElement(true),
        "#queue-status": makeElement(true),
        "#output": makeElement(true),
        "#empty-output": makeElement(false),
        "#error-output": makeElement(true),
        "#html-output": makeElement(true),
      }
      const posted: Array<{ message: unknown; targetOrigin: string }> = []
      const windowObj: Record<string, unknown> = {
        location: { search: "", pathname: "/", origin: "http://127.0.0.1" },
        history: { replaceState: () => {} },
        parent: {
          postMessage: (message: unknown, targetOrigin: string) => {
            posted.push({ message, targetOrigin })
          },
        },
        addEventListener: () => {},
        getComputedStyle: () => ({ maxHeight: "144px" }),
      }
      let resolveFetch: (() => void) | null = null
      const fetchDone = new Promise<void>(resolve => { resolveFetch = resolve })
      const context = createContext({
        window: windowObj,
        document: {
          querySelector: (selector: string) => elements[selector] ?? null,
          querySelectorAll: () => [],
          createElement: () => makeElement(false),
          addEventListener: () => {},
        },
        URLSearchParams,
        URL,
        Set,
        Map,
        Array,
        Object,
        String,
        Number,
        Boolean,
        JSON,
        Math,
        Date,
        Promise,
        setTimeout: () => 0,
        clearTimeout: () => {},
        fetch: async () => {
          queueMicrotask(() => resolveFetch?.())
          return {
            ok: true,
            json: async () => ({
              latest_run: { id: `run-${status}`, status, node_runs: [] },
              latest_traces: [],
            }),
          }
        },
      })
      for (const source of scripts) {
        new Script(source).runInContext(context)
      }
      await fetchDone
      await new Promise(resolve => setImmediate(resolve))
      return { elements, posted }
    }

    const failed = await runViewerWithStatus("failed")
    assert.equal(failed.elements["#error-output"]!.hidden, false, "failed run must show error sentence")
    assert.equal(failed.elements["#error-output"]!.textContent, "This Workflow cannot run right now.")
    assert.equal(failed.elements["#run-state"]!.hidden, true, "failed run must hide run-state")
    assert.equal(failed.elements["#run-dot"]!.hidden, true, "failed run must leave no dot")
    assert.equal(failed.posted.length, 1, "failed run must notify parent page once")
    assert.deepEqual(
      {
        type: (failed.posted[0]!.message as Record<string, unknown>).type,
        status: (failed.posted[0]!.message as Record<string, unknown>).status,
      },
      { type: "chariox:publication:settled", status: "failed" },
    )

    const stopped = await runViewerWithStatus("stopped")
    assert.equal(stopped.elements["#error-output"]!.hidden, true, "stopped run must not show error")
    assert.equal(stopped.elements["#error-output"]!.textContent, "")
    assert.equal(stopped.elements["#run-state"]!.hidden, true, "stopped run must hide run-state")
    assert.equal(stopped.elements["#run-dot"]!.hidden, true, "stopped run must leave no dot")
    assert.equal(stopped.posted.length, 1, "stopped run must notify parent page once")
    assert.deepEqual(
      {
        type: (stopped.posted[0]!.message as Record<string, unknown>).type,
        status: (stopped.posted[0]!.message as Record<string, unknown>).status,
      },
      { type: "chariox:publication:settled", status: "stopped" },
    )

    const running = await runViewerWithStatus("running")
    assert.equal(running.elements["#error-output"]!.hidden, true, "running run must not show error")
    assert.equal(running.elements["#run-state"]!.hidden, false, "running run must show run-state")
    assert.equal(running.elements["#run-state"]!.dataset.state, "active")
    assert.equal(running.elements["#run-dot"]!.hidden, false, "running run must show dot")
    assert.equal(running.elements["#run-dot"]!.dataset.state, "active")
    assert.equal(running.elements["#run-dot"]!.getAttribute("aria-label"), "Working")
    assert.equal(running.posted.length, 0, "running run must not notify parent page as settled")
  } finally {
    await app.close()
  }
})

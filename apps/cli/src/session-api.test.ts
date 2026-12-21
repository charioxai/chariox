import assert from "node:assert/strict"
import test from "node:test"

import type { RuntimeSession } from "./cli-types.js"
import type { LocalIpcClient } from "./ipc.js"
import { attachSessionView, createSession, getSessionState } from "./session-api.js"

test("createSession forwards workspace live sync mode to the kernel request", async () => {
  const sent: Record<string, unknown>[] = []
  const client = {
    send: async (request: Record<string, unknown>) => {
      sent.push(request)
      return { SessionCreated: { session: runtimeSession({ workspace_live_sync_mode: "managed" }) } }
    },
  } as unknown as LocalIpcClient

  const session = await createSession(
    client,
    "/workspace",
    "/workspace",
    undefined,
    undefined,
    null,
    "managed",
  )

  assert.deepEqual(sent, [{
    CreateSession: {
      workspace_id: "/workspace",
      worktree_id: "/workspace",
      alias: null,
      slice_ref: null,
      workspace_live_sync_mode: "managed",
    },
  }])
  assert.equal(session.workspace_live_sync_mode, "managed")
})

test("createSession forwards worker kernel placement to the kernel request", async () => {
  const sent: Record<string, unknown>[] = []
  const client = {
    send: async (request: Record<string, unknown>) => {
      sent.push(request)
      return { SessionCreated: { session: runtimeSession() } }
    },
  } as unknown as LocalIpcClient

  await createSession(
    client,
    "/workspace",
    "/workspace",
    undefined,
    undefined,
    null,
    "off",
    "kernel-worker",
  )

  assert.deepEqual(sent, [{
    CreateSession: {
      workspace_id: "/workspace",
      worktree_id: "/workspace",
      alias: null,
      slice_ref: null,
      kernel_ref: "kernel-worker",
      workspace_live_sync_mode: "unrestricted",
    },
  }])
})

test("createSession forwards worktree placement to the kernel request", async () => {
  const sent: Record<string, unknown>[] = []
  const client = {
    send: async (request: Record<string, unknown>) => {
      sent.push(request)
      return { SessionCreated: { session: runtimeSession() } }
    },
  } as unknown as LocalIpcClient

  await createSession(
    client,
    "/workspace",
    "/workspace",
    undefined,
    undefined,
    null,
    null,
    null,
    {
      target_directory: "../feature",
      branch: "feature/session",
      from_ref: "main",
    },
  )

  assert.deepEqual(sent, [{
    CreateSession: {
      workspace_id: "/workspace",
      worktree_id: "/workspace",
      alias: null,
      slice_ref: null,
      worktree_placement: {
        target_directory: "../feature",
        branch: "feature/session",
        from_ref: "main",
      },
    },
  }])
})

test("createSession forwards the selected project policy to the kernel request", async () => {
  const sent: Record<string, unknown>[] = []
  const client = {
    send: async (request: Record<string, unknown>) => {
      sent.push(request)
      return { SessionCreated: { session: runtimeSession({ project_id: "project-1" }) } }
    },
  } as unknown as LocalIpcClient

  await createSession(
    client,
    "/workspace",
    "/workspace",
    undefined,
    undefined,
    null,
    null,
    null,
    null,
    { kind: "existing", project_id: "project-1" },
  )

  assert.deepEqual(sent, [{
    CreateSession: {
      workspace_id: "/workspace",
      worktree_id: "/workspace",
      alias: null,
      slice_ref: null,
      project_selection: { kind: "existing", project_id: "project-1" },
    },
  }])
})

test("getSessionState merges projected agent activity into the returned session", async () => {
  const client = {
    send: async () => ({
      SessionState: {
        session: runtimeSession({
          agents: [{
            id: "agent-1",
          } as RuntimeSession["agents"][number]],
        }),
        agent_activity: {
          "agent-1": {
            status: "working",
            prompt_status: "running",
            busy: true,
            unread_idle_output: false,
          },
        },
        agent_activity_revision: 9,
      },
    }),
  } as unknown as LocalIpcClient

  const session = await getSessionState(client, "session-1")

  assert.deepEqual(session.agent_activity, {
      "agent-1": {
        status: "working",
        prompt_status: "running",
        busy: true,
        unread_idle_output: false,
      },
    })
  assert.equal(session.agent_activity_revision, 9)
})

test("getSessionState returns the Room's process rows with the session", async () => {
  const row = {
    owner: { kind: "terminal" as const, id: "terminal-1" },
    process_id: "process-1",
    pid: 42,
    command: "sleep",
    resident_set_bytes: 1024,
    cpu_millis: 0,
    sampled_at_ms: 10,
    age_ms: 10,
  }
  const client = {
    send: async () => ({ SessionState: { session: runtimeSession(), processes: [row] } }),
  } as unknown as LocalIpcClient

  const session = await getSessionState(client, "session-1")

  assert.deepEqual(session.processes, [row])
})

test("attachSessionView returns the Room's process and job rows with the session", async () => {
  const row = {
    owner: { kind: "agent" as const, id: "agent-1" },
    process_id: "process-1",
    pid: 42,
    command: "node",
    resident_set_bytes: 1024,
    cpu_millis: 0,
    sampled_at_ms: 10,
    age_ms: 10,
  }
  const client = {
    send: async () => ({
      SessionViewAttached: {
        attachment: { id: "attachment-1", session_id: "session-1" },
        state: { SessionState: { session: runtimeSession(), processes: [row], jobs: [{ job_id: "j", agent_id: "a", command: "build", state: "starting", placement: "remote", started_at_ms: 1, deleted: false }] } },
        history: { SessionHistoryOutline: { agents: [] } },
      },
    }),
  } as unknown as LocalIpcClient

  const view = await attachSessionView(client, "session-1", "client-1")

  assert.deepEqual(view.session.processes, [row])
  assert.equal(view.session.jobs?.[0]?.job_id, "j")
})

test("attachSessionView rejects malformed attachment/history payloads and listSessions tolerates non-finite timestamps", async () => {
  const { listSessions } = await import("./session-api.js")
  await assert.rejects(
    attachSessionView({
      send: async () => ({
        SessionViewAttached: {
          attachment: null,
          state: { SessionState: { session: runtimeSession(), processes: [] } },
          history: { SessionHistoryOutline: { agents: [] } },
        },
      }),
    } as unknown as LocalIpcClient, "session-1", "client-1"),
    /initial view session mismatch/,
  )
  await assert.rejects(
    attachSessionView({
      send: async () => ({
        SessionViewAttached: {
          attachment: { id: "attachment-1", session_id: "session-1" },
          state: { SessionState: { session: runtimeSession(), processes: [] } },
          history: { SessionHistoryOutline: { agents: null } },
        },
      }),
    } as unknown as LocalIpcClient, "session-1", "client-1"),
    /initial view history agent mismatch/,
  )
  const sessions = await listSessions({
    send: async () => ({
      SessionsListed: {
        sessions: [
          runtimeSession({ id: "s-nan", created_at_ms: Number.NaN }),
          runtimeSession({ id: "s-newer", created_at_ms: 200 }),
          runtimeSession({ id: "s-older", created_at_ms: 100 }),
        ],
      },
    }),
  } as unknown as LocalIpcClient)
  assert.deepEqual(sessions.map((s) => s.id), ["s-newer", "s-older", "s-nan"])
})

function runtimeSession(overrides: Partial<RuntimeSession> = {}): RuntimeSession {
  return {
    id: "session-1",
    project_id: "project-default",
    alias: null,
    workspace_id: "/workspace",
    worktree_id: "/workspace",
    created_at_ms: 1,
    status: "Active",
    agent_defaults: {
      provider: "opencode",
      model: "gpt-5.4",
      effort: "medium",
      account_profile: null,
      execution_mode: "build",
      permission_level: "yolo",
    },
    active_provider_run_id: null,
    connected_cli_count: 0,
    active_prompt: null,
    queued_prompts: [],
    focused_agent_id: null,
    agents: [],
    workflows: [],
    workflow_runs: [],
    workflow_watchdogs: [],
    workflow_consoles: [],
    config_state: {
      version: 1,
      values: {},
      updated_by_attachment_id: null,
    },
    ...overrides,
  }
}

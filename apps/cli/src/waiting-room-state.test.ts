import assert from "node:assert/strict"
import test from "node:test"

import type { SliceRecord } from "./cli-types.js"

import type { SessionListEntry } from "./sessions.js"
import { setProviderRegistry, unavailableProviderCatalog } from "./provider-catalog.js"
import { createWaitingRoomState, createWaitingRoomState as createStartState, normalizeWaitingRoomState, normalizeWaitingRoomState as normalizeStartState } from "./waiting-room-state.js"
import type { WaitingRoomState } from "./waiting-room-types.js"
import { registerKernelProviders, testProviderCatalog } from "./kernel-provider-registry.fixture.js"

registerKernelProviders()

test("offline start screen keeps an empty provider until a kernel list arrives, then picks the first backend", () => {
  setProviderRegistry([])
  try {
    const offlineCatalog = unavailableProviderCatalog({ source: "local_fallback" })
    const offlineState = createStartState([], offlineCatalog, "", "default", "")
    assert.equal(offlineState.providerId, "")
    assert.equal(offlineState.effort, "")

    registerKernelProviders()
    const onlineCatalog = testProviderCatalog()
    const connectedState = normalizeStartState(offlineState, [], onlineCatalog)
    assert.equal(connectedState.providerId, "antigravity")

    const configuredState = normalizeStartState(
      { ...offlineState, providerId: "codex" },
      [],
      onlineCatalog,
    )
    assert.equal(configuredState.providerId, "codex")
  } finally {
    registerKernelProviders()
  }
})

test("start screen preserves configured model and effort when daemon catalog arrives before providerCommandCatalogs", () => {
  setProviderRegistry([])
  try {
    const daemonCatalog = {
      all: [
        {
          id: "claude",
          name: "Claude",
          remote_machine_aliases: [],
          models: {
            "claude-sonnet-4": { id: "claude-sonnet-4", name: "Claude Sonnet 4", status: "active", variants: { medium: {}, high: {} } },
          },
        },
        {
          id: "opencode",
          name: "OpenCode",
          remote_machine_aliases: [],
          models: {
            "gpt-5.4": { id: "gpt-5.4", name: "gpt-5.4", status: "active", variants: { low: {}, high: {} } },
          },
        },
        {
          id: "anthropic",
          name: "Anthropic",
          remote_machine_aliases: [],
          models: {
            "claude-sonnet-4": { id: "claude-sonnet-4", name: "Claude Sonnet 4", status: "active", variants: { medium: {}, high: {} } },
          },
        },
      ],
      default: { claude: "claude-sonnet-4", opencode: "gpt-5.4" },
      connected: ["claude", "opencode", "anthropic"],
      source: "daemon" as const,
    }

    const claudeState = createStartState([], daemonCatalog, "claude-p", "claude/claude-sonnet-4", "high")
    assert.equal(claudeState.modelId, "claude/claude-sonnet-4")
    assert.equal(claudeState.effort, "high")

    const opencodeThirdParty = createStartState([], daemonCatalog, "opencode", "anthropic/claude-sonnet-4", "medium")
    assert.equal(opencodeThirdParty.modelId, "anthropic/claude-sonnet-4")
    assert.equal(opencodeThirdParty.effort, "medium")
  } finally {
    registerKernelProviders()
  }
})

test("start screen preserves configured effort with model=default when providerCommandCatalogs arrives before providerCatalog", () => {
  registerKernelProviders()
  const emptyFallback = unavailableProviderCatalog({ source: "local_fallback" })
  const initial = createStartState([], emptyFallback, "codex", "default", "high")
  assert.equal(initial.effort, "high")
  const reconciled = normalizeStartState(initial, [], emptyFallback)
  assert.equal(reconciled.modelId, "default")
  assert.equal(reconciled.effort, "high")
  const hydrated = normalizeStartState(reconciled, [], testProviderCatalog())
  assert.equal(hydrated.effort, "high")
})

test("waiting room state creation normalizes provider model, variant, and theme", () => {
  const catalog = testProviderCatalog()
  const state = createWaitingRoomState([], catalog, "opencode", "opencode/gpt-5.4", "high", "missing-theme")

  assert.equal(state.focus, "new")
  assert.equal(state.providerId, "opencode")
  assert.equal(state.workspaceLiveSyncMode, "off")
  assert.notEqual(state.modelId, "")
  assert.notEqual(state.effort, "")
  assert.equal(state.themeId, "opencode")
})

test("MP-08/MP-11 local fallback metadata cannot replace the kernel configured model and effort", () => {
  const catalog = testProviderCatalog({ source: "local_fallback" })
  const initial = createWaitingRoomState([], catalog, "opencode", "default", "")
  const state = normalizeWaitingRoomState({ ...initial, providerId: "codex", modelId: "codex/gpt-6.1-sol", effort: "high" }, [], catalog)
  assert.equal(state.modelId, "codex/gpt-6.1-sol")
  assert.equal(state.effort, "high")
})

test("waiting room state normalization bounds indexes and redirects unavailable focus", () => {
  const catalog = testProviderCatalog()
  const sessions = [
    session({ id: "one", last_used_at_ms: Date.UTC(2026, 0, 1) }),
    session({ id: "two", last_used_at_ms: Date.UTC(2026, 0, 2) }),
  ]

  const normalized = normalizeWaitingRoomState(
    startState({
      focus: "session",
      sessionIndex: 5,
      machineIndex: 3,
      remoteKernelIndex: 2,
      terminalIndex: 4,
      workspaceLiveSyncMode: "invalid" as WaitingRoomState["workspaceLiveSyncMode"],
      sliceSelectionId: "slice-1",
    }),
    sessions,
    catalog,
    undefined,
    {
      slices: [slice()],
      machines: [{ machine_id: "machine-1", online: true, kernel_count: 1 }],
      kernels: [{ kernel_id: "kernel-1", machine_id: "machine-1" }],
      terminals: [{ terminal_id: "terminal-1", terminal_type: "cli", paired_at_ms: 0, revoked: false }],
    },
  )

  assert.equal(normalized.focus, "session")
  assert.equal(normalized.sessionIndex, 1)
  assert.equal(normalized.machineIndex, 0)
  assert.equal(normalized.remoteKernelIndex, 0)
  assert.equal(normalized.terminalIndex, 0)
  assert.equal(normalized.workspaceLiveSyncMode, "off")
  assert.equal(normalized.sliceSelectionId, "slice-1")

  const headedSliceCreate = normalizeWaitingRoomState(
    startState({
      sliceSelectionId: "new:headed",
      sliceDisplayMode: "headless",
    }),
    [],
    catalog,
  )
  assert.equal(headedSliceCreate.sliceSelectionId, "new")
  assert.equal(headedSliceCreate.sliceDisplayMode, "headed")

  const withoutSessions = normalizeWaitingRoomState(
    startState({ focus: "join-sessions", sessionIndex: 3 }),
    [],
    catalog,
  )
  assert.equal(withoutSessions.focus, "new")
  assert.equal(withoutSessions.sessionIndex, 0)
})

test("waiting room state normalization clamps stale unattached agent indexes", () => {
  const catalog = testProviderCatalog()
  const normalizedHigh = normalizeWaitingRoomState(
    startState({ focus: "external-session", externalSessionIndex: 99 }),
    [],
    catalog,
    undefined,
    {
      externalProviderSessions: [
        externalSession("codex:old", 100),
        externalSession("opencode:middle", 200),
        externalSession("claude:recent", 300),
      ],
    },
  )
  const normalizedLow = normalizeWaitingRoomState(
    startState({ focus: "external-session", externalSessionIndex: -4 }),
    [],
    catalog,
    undefined,
    {
      externalProviderSessions: [
        externalSession("codex:old", 100),
        externalSession("opencode:middle", 200),
        externalSession("claude:recent", 300),
      ],
    },
  )

  assert.equal(normalizedHigh.focus, "external-session")
  assert.equal(normalizedHigh.externalSessionIndex, 2)
  assert.equal(normalizedLow.focus, "external-session")
  assert.equal(normalizedLow.externalSessionIndex, 0)
})

function startState(overrides: Partial<WaitingRoomState> = {}): WaitingRoomState {
  return {
    focus: "new",
    sessionIndex: 0,
    machineIndex: 0,
    remoteKernelIndex: 0,
    terminalIndex: 0,
    worktreeSelectionId: "main",
    workspaceLiveSyncMode: "off",
    sliceSelectionId: "none",
    providerId: "opencode",
    modelId: "opencode/gpt-5.4",
    effort: "high",
    themeId: "opencode",
    introStep: 0,
    keyState: { up: false, down: false, left: false, right: false },
    ...overrides,
  }
}

function session(overrides: Partial<SessionListEntry> = {}): SessionListEntry {
  return {
    id: "session-1",
    alias: null,
    worktree_id: "/workspace/tree",
    status: "Active",
    created_at_ms: Date.UTC(2026, 0, 1, 9, 0),
    last_used_at_ms: Date.UTC(2026, 0, 1, 9, 0),
    ...overrides,
  }
}

function slice(overrides: Partial<SliceRecord> = {}): SliceRecord {
  return {
    id: "slice-1",
    name: "linux-dev",
    owner_kernel_id: "kernel-local",
    owner_machine_id: "machine-local",
    backend: "local_docker",
    os: "linux",
    status: "running",
    workspace_mount: null,
    worker_kernel_ref: "slice:slice-1",
    worker_kernel_id: "kernel-slice",
    worker_machine_id: "machine-slice",
    providers: ["codex"],
    display_endpoint: null,
    created_at_ms: 0,
    updated_at_ms: 0,
    ...overrides,
  }
}

function externalSession(externalSessionId: string, lastModifiedAtMs: number) {
  const [provider = "codex", providerSessionId = externalSessionId] = externalSessionId.split(":")
  return {
    external_session_id: externalSessionId,
    provider,
    provider_session_id: providerSessionId,
    title: null,
    title_source: null,
    first_prompt_preview: null,
    created_at_ms: null,
    last_modified_at_ms: lastModifiedAtMs,
    worktree_path: null,
    account_profile: null,
  }
}

import assert from "node:assert/strict"
import test from "node:test"

import type {
  AgentInstance,
  RuntimeProviderRun,
} from "./cli-types.js"
import type { ProviderCatalog } from "./provider-catalog.js"
import { createProviderPromptProjectionController } from "./provider-prompt-projection-controller.js"
import type { WaitingRoomState } from "./waiting-room-types.js"

test("provider prompt projection leaves provider empty when nothing is selected", () => {
  const controller = createController({
    state: startState({ providerId: "", modelId: "default", effort: "" }),
    defaults: { model: "default", effort: "" },
  })

  assert.equal(controller.currentProviderSelection().provider, "")
  assert.deepEqual(
    controller.promptMetaParts().map((part) => part.text),
    ["No provider selected"],
  )
})

function createController(options: {
  getProviderRun?: () => RuntimeProviderRun | null
  getFocusedAgent?: () => AgentInstance | null
  state?: ReturnType<typeof startState>
  defaults: { provider?: string; model: string; effort: string }
}) {
  return createProviderPromptProjectionController({
    getProviderRun: options.getProviderRun ?? (() => null),
    getFocusedAgent: options.getFocusedAgent ?? (() => null),
    getWaitingRoomState: () => options.state ?? startState(),
    getDefaults: () => options.defaults,
    getProviderCatalog: catalog,
  })
}

test("provider prompt projection prefers provider run, then focused agent, then waiting room/defaults", () => {
  let run: RuntimeProviderRun | null = providerRun({
    agent_instance_id: "agent-a",
    provider: "codex",
    model: "gpt-6-luna",
    variant: "low",
  })
  const controller = createController({
    getProviderRun: () => run,
    getFocusedAgent: () => agent("agent-a", {
      provider: "codex",
      model: "openai/gpt-5.3-codex",
      effort: "medium",
    }),
    state: startState({
      providerId: "opencode",
      modelId: "anthropic/claude-sonnet-4",
      effort: "high",
    }),
    defaults: {
      provider: "opencode",
      model: "default-model",
      effort: "default-effort",
    },
  })

  assert.deepEqual(controller.currentProviderSelection(), {
    provider: "codex",
    accountProfile: "default",
    model: "gpt-6-luna",
    effort: "low",
  })
  assert.equal(controller.currentModelId(), "gpt-6-luna")
  assert.equal(controller.currentVariantId(), "low")

  // A run of the agent's previous provider no longer describes it.
  run = providerRun({
    agent_instance_id: "agent-a",
    provider: "openai",
    model: "opencode/gpt-5.4",
    variant: "low",
  })

  assert.deepEqual(controller.currentProviderSelection(), {
    provider: "codex",
    accountProfile: "default",
    model: "openai/gpt-5.3-codex",
    effort: "medium",
  })

  run = null

  assert.deepEqual(controller.currentProviderSelection(), {
    provider: "codex",
    accountProfile: "default",
    model: "openai/gpt-5.3-codex",
    effort: "medium",
  })
})

test("provider prompt projection derives prompt meta and usage", () => {
  let focusedAgent: AgentInstance | null = null
  let run: RuntimeProviderRun | null = providerRun({
    provider: "opencode",
    model: "opencode/gpt-5.4",
    variant: "high",
    usage_tokens_total: 42_100,
    usage: {
      context_tokens: 4096,
    },
  })
  const controller = createProviderPromptProjectionController({
    getProviderRun: () => run,
    getFocusedAgent: () => focusedAgent,
    getWaitingRoomState: () => startState(),
    getDefaults: () => ({
      provider: "opencode",
      model: "default-model",
      effort: "medium",
    }),
    getProviderCatalog: catalog,
  })

  assert.deepEqual(
    controller.promptMetaParts().map((part) => part.text),
    ["OpenCode", "opencode/gpt-5.4", "High"],
  )
  assert.equal(controller.promptUsageMeta()?.tokensLabel, "42,100 tok")
  assert.equal(controller.promptUsageMeta()?.usageLabel, "4%")

  focusedAgent = agent("agent-a")
  run = providerRun({
    agent_instance_id: "agent-b",
    provider: "opencode",
    model: "opencode/gpt-5.4",
    variant: "high",
    usage_tokens_total: 42_100,
    usage: {
      context_tokens: 4096,
    },
  })

  assert.deepEqual(
    controller.promptMetaParts().map((part) => part.text),
    ["OpenCode", "Default", "High"],
  )
  assert.equal(controller.promptUsageMeta(), null)
})

test("provider prompt projection uses owned provider run metadata for focused agent", () => {
  const controller = createProviderPromptProjectionController({
    getProviderRun: () => providerRun({
      agent_instance_id: "agent-a",
      provider: "opencode",
      model: "opencode/gpt-5.4",
      variant: "high",
      usage_tokens_total: 42_100,
      usage: {
        context_tokens: 4096,
      },
    }),
    getFocusedAgent: () => agent("agent-a"),
    getWaitingRoomState: () => startState(),
    getDefaults: () => ({
      provider: "opencode",
      model: "default-model",
      effort: "medium",
    }),
    getProviderCatalog: catalog,
  })

  assert.deepEqual(
    controller.promptMetaParts().map((part) => part.text),
    ["OpenCode", "opencode/gpt-5.4", "High"],
  )
  assert.equal(controller.promptUsageMeta()?.tokensLabel, "42,100 tok")
  assert.equal(controller.promptUsageMeta()?.usageLabel, "4%")
})

function startState(overrides: Partial<WaitingRoomState> = {}): WaitingRoomState {
  return {
    focus: "new",
    sessionIndex: 0,
    machineIndex: 0,
    remoteKernelIndex: 0,
    terminalIndex: 0,
    worktreeSelectionId: "existing:/workspace",
    workspaceLiveSyncMode: "off",
    providerId: "opencode",
    modelId: "opencode/gpt-5.4",
    effort: "high",
    themeId: "opencode",
    introStep: 0,
    keyState: { up: false, down: false, left: false, right: false },
    ...overrides,
  }
}

function agent(id: string, overrides: Partial<AgentInstance> = {}): AgentInstance {
  return {
    id,
    agent_ref: id,
    session_id: "session-1",
    alias: null,
    provider: "opencode",
    model: "default",
    worktree_id: "/workspace/tree",
    state: "Idle",
    is_processing: false,
    grid_row: 0,
    grid_col: 0,
    grid_row_span: 1,
    grid_col_span: 1,
    created_at_ms: 1,
    last_activity_at_ms: 1,
    ...overrides,
  }
}

function providerRun(overrides: Partial<RuntimeProviderRun> = {}): RuntimeProviderRun {
  return {
    id: "run-1",
    session_id: "session-1",
    agent_instance_id: null,
    adapter_key: "adapter",
    provider: "openai",
    account_profile: "default",
    model: "opencode/gpt-5.4",
    variant: "high",
    usage_tokens_total: null,
    state: "active",
    ...overrides,
  }
}

function catalog(): ProviderCatalog {
  return {
    all: [
      {
        id: "opencode",
        name: "OpenCode Zen",
        models: {
          "gpt-5.4": {
            id: "gpt-5.4",
            name: "GPT-5.4",
            status: "active",
            limit: {
              context: 100_000,
            },
            variants: {
              low: {},
              high: {},
            },
          },
        },
      },
    ],
    default: {
      opencode: "gpt-5.4",
    },
    connected: ["opencode"],
  }
}

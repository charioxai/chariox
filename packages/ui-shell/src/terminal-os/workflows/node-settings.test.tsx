// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  setProviderRegistry,
  type KernelId,
  type Navigator,
  type PromptAgentConfiguration,
  type ProviderAccountProfile,
  type RoomSession,
} from "@chariox/terminal-domain"
import type { RuntimeAgentSummary, RuntimeWorkflowNodeSummary, RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import type { WorkflowSession } from "../data/workflow-session.js"
import { NodeSettings } from "./node-settings.js"

const store = <T,>(value: T) => ({ get: () => value, subscribe: () => () => {} })

const makeAccount = (overrides: Partial<ProviderAccountProfile> & Pick<ProviderAccountProfile, "provider" | "profile_id" | "label">): ProviderAccountProfile => ({
  owner_user_id: "owner",
  origin: "chariox_created",
  auth_state: "authenticated",
  is_default: false,
  ...overrides,
})

function parameterRows(): ReadonlyMap<string, string> {
  const dl = document.querySelector<HTMLDListElement>('dl.workflow-node-parameters[aria-label="Agent parameters"]')
  assert.ok(dl, "Agent parameters list should render")
  const rows = new Map<string, string>()
  const dts = Array.from(dl.querySelectorAll("dt"))
  const dds = Array.from(dl.querySelectorAll("dd"))
  assert.equal(dts.length, dds.length)
  for (let i = 0; i < dts.length; i += 1) {
    rows.set(dts[i]!.textContent ?? "", dds[i]!.textContent ?? "")
  }
  return rows
}

async function renderNodeSettings(options: {
  readonly node?: Partial<RuntimeWorkflowNodeSummary>
  readonly agent?: RuntimeAgentSummary | undefined
  readonly configuration: PromptAgentConfiguration | null | (() => Promise<PromptAgentConfiguration | null>)
  readonly accountsByKernel?: Readonly<Record<string, readonly ProviderAccountProfile[]>>
}) {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)

  const kernelId = "k-home" as KernelId
  const byKernel: Record<string, { state: "ready"; catalog: { accounts: readonly ProviderAccountProfile[] } }> = {}
  for (const [id, accounts] of Object.entries(options.accountsByKernel ?? {})) {
    byKernel[id] = { state: "ready", catalog: { accounts } }
  }
  const warmed: string[] = []
  let readCount = 0

  const navigator = {
    kernels: store({
      byId: {
        "k-home": { id: "k-home", name: "Laptop", link: { state: "ready", protocol: 1090 }, availability: { listed: true }, connectivity: { state: "connected" } },
        "k-worker": { id: "k-worker", name: "Server", link: { state: "ready", protocol: 1090 }, availability: { listed: true }, connectivity: { state: "connected" } },
      },
      order: ["k-home", "k-worker"],
    }),
    launch: store({ byKernel }),
    warmLaunch: (id: string) => { warmed.push(id) },
    stops: { turns: store([]), ends: store([]), stop: async () => {} },
    prompts: {
      failures: store([]),
      configuration: async () => {
        readCount += 1
        return typeof options.configuration === "function" ? options.configuration() : options.configuration
      },
      submit: async () => {},
    },
  } as unknown as Navigator

  const room = {
    state: store({ agents: [], transcripts: {} }),
  } as unknown as RoomSession

  const controller = {
    state: store({ providerRuns: new Map() }),
    design: async () => {},
  } as unknown as WorkflowSession

  const workflow = {
    id: "wf-1",
    alias: "Release check",
    endpoints: [],
    nodes: [],
  } as unknown as RuntimeWorkflowSummary

  const node = {
    id: "node-1",
    agent_id: "agent-1",
    public_label: "Reviewer",
    instructions: "Check release notes.",
    max_turns: null,
    ...options.node,
  } as unknown as RuntimeWorkflowNodeSummary

  const draw = async (agent: RuntimeAgentSummary | undefined = options.agent) => {
    await act(async () => {
      root.render(
        <NodeSettings
          node={node}
          workflow={workflow}
          agent={agent}
          controller={controller}
          room={room}
          navigator={navigator}
          kernelId={kernelId}
          roomId="room-1"
        />,
      )
      await Promise.resolve()
    })
  }

  await draw(options.agent)

  return {
    rerender: draw,
    warmed,
    getReadCount: () => readCount,
    cleanup: async () => {
      await act(async () => root.unmount())
      host.remove()
    },
  }
}

test.beforeEach(() => {
  setProviderRegistry([
    { id: "claude", display_name: "Claude", backends: [{ id: "claude", label: "Claude" }], hosts_third_party_models: false },
    { id: "codex", display_name: "Codex", backends: [{ id: "codex", label: "Codex" }], hosts_third_party_models: false },
  ])
})

test("shows plain Account row with provider and human account name from Accounts catalog, with no warning", async (t) => {
  const view = await renderNodeSettings({
    configuration: {
      provider: "claude",
      accountProfile: "default",
      model: "claude-opus-4-6",
      effort: "high",
      mode: "build",
      permission: "yolo",
      worktree: "",
    },
    accountsByKernel: {
      "k-home": [
        makeAccount({ provider: "claude", profile_id: "claude-personal", label: "Personal", is_default: true }),
      ],
    },
  })
  t.after(view.cleanup)

  const rows = parameterRows()
  assert.equal(rows.get("Provider"), "claude")
  assert.equal(rows.get("Account"), "Claude · Personal")
  assert.equal(rows.get("Model"), "claude-opus-4-6")
  assert.ok(document.querySelector('[role="alert"]') === null)
  const dl = document.querySelector("dl.workflow-node-parameters")!
  assert.ok(dl.querySelector("[data-warning], .warning, .ap-warning") === null)
})

test("leased agent reads home Accounts catalog first (for default and named ids) and uses worker only for an unmatched named id", async (t) => {
  const copiedId = "copy-069b9acbfe8818eef486256297cdc490e142836b"

  // 1. Leased agent with "default" uses the HOME kernel's default, never the worker's default.
  const defaultView = await renderNodeSettings({
    configuration: {
      provider: "claude",
      accountProfile: "default",
      model: "claude-opus-4-6",
      effort: "high",
      mode: "build",
      permission: "yolo",
      worktree: "",
      workerKernelId: "k-worker",
    },
    accountsByKernel: {
      "k-home": [makeAccount({ provider: "claude", profile_id: "home-def", label: "Home Personal", is_default: true })],
      "k-worker": [makeAccount({ provider: "claude", profile_id: "worker-def", label: "Worker Account", is_default: true })],
    },
  })
  assert.equal(parameterRows().get("Account"), "Claude · Home Personal")
  await defaultView.cleanup()

  // 2. Leased agent with "default" and no home default does NOT fall back to worker default.
  const noHomeDefaultView = await renderNodeSettings({
    configuration: {
      provider: "claude",
      accountProfile: "default",
      model: "claude-opus-4-6",
      effort: "high",
      mode: "build",
      permission: "yolo",
      worktree: "",
      workerKernelId: "k-worker",
    },
    accountsByKernel: {
      "k-worker": [makeAccount({ provider: "claude", profile_id: "worker-def", label: "Worker Account", is_default: true })],
    },
  })
  assert.equal(parameterRows().has("Account"), false)
  assert.deepEqual(noHomeDefaultView.warmed, ["k-home"])
  await noHomeDefaultView.cleanup()

  // 3. Leased agent with a named account present on HOME prefers HOME over worker.
  const homeNamedView = await renderNodeSettings({
    configuration: {
      provider: "claude",
      accountProfile: copiedId,
      model: "claude-sonnet-4-6",
      effort: "medium",
      mode: "build",
      permission: "required",
      worktree: "",
      workerKernelId: "k-worker",
    },
    accountsByKernel: {
      "k-home": [makeAccount({ provider: "claude", profile_id: copiedId, label: "Home Work" })],
      "k-worker": [makeAccount({ provider: "claude", profile_id: copiedId, label: "Worker Work" })],
    },
  })
  assert.equal(parameterRows().get("Account"), "Claude · Home Work")
  assert.equal(document.body.textContent?.includes("copy-"), false)
  await homeNamedView.cleanup()

  // 4. Leased agent with a named id absent from HOME falls back to worker's catalog.
  const workerNamedView = await renderNodeSettings({
    configuration: {
      provider: "claude",
      accountProfile: copiedId,
      model: "claude-sonnet-4-6",
      effort: "medium",
      mode: "build",
      permission: "required",
      worktree: "",
      workerKernelId: "k-worker",
    },
    accountsByKernel: {
      "k-home": [makeAccount({ provider: "claude", profile_id: "other", label: "Other", is_default: true })],
      "k-worker": [makeAccount({ provider: "claude", profile_id: copiedId, label: "Worker Work" })],
    },
  })
  t.after(workerNamedView.cleanup)
  assert.equal(parameterRows().get("Account"), "Claude · Worker Work")
  assert.equal(document.body.textContent?.includes("copy-"), false)
})

test("updates Account row when provider or account_profile changes while settings are open and falls back to agent.account_profile", async (t) => {
  let activeConfig: PromptAgentConfiguration | null = {
    provider: "claude",
    accountProfile: "acct-personal",
    model: "claude-opus-4-6",
    effort: "high",
    mode: "build",
    permission: "yolo",
    worktree: "",
  }
  const view = await renderNodeSettings({
    agent: { id: "agent-1", provider: "claude", account_profile: "acct-personal", model: "claude-opus-4-6" },
    configuration: async () => activeConfig,
    accountsByKernel: {
      "k-home": [
        makeAccount({ provider: "claude", profile_id: "acct-personal", label: "Personal", is_default: true }),
        makeAccount({ provider: "claude", profile_id: "acct-work", label: "Work" }),
        makeAccount({ provider: "codex", profile_id: "acct-codex", label: "Codex Team", is_default: true }),
      ],
    },
  })
  t.after(view.cleanup)

  assert.equal(parameterRows().get("Account"), "Claude · Personal")
  assert.equal(view.getReadCount(), 1)

  // Account changes while NodeSettings stays open: re-reads configuration and updates the row.
  activeConfig = { ...activeConfig, accountProfile: "acct-work" }
  await view.rerender({ id: "agent-1", provider: "claude", account_profile: "acct-work", model: "claude-opus-4-6" })
  assert.equal(view.getReadCount(), 2)
  assert.equal(parameterRows().get("Account"), "Claude · Work")

  // Provider changes while NodeSettings stays open and configuration falls back to agent.account_profile when null.
  activeConfig = null
  await view.rerender({ id: "agent-1", provider: "codex", account_profile: "acct-codex", model: "gpt-5" })
  assert.equal(view.getReadCount(), 3)
  assert.equal(parameterRows().get("Provider"), "codex")
  assert.equal(parameterRows().get("Account"), "Codex · Codex Team")
})

test("omits Account row when profile id is unmatched, internal-only, or step has no configured account", async (t) => {
  const copiedId = "copy-069b9acbfe8818eef486256297cdc490e142836b"

  // 1. Unmatched copied internal id must not leak copy-...
  let view = await renderNodeSettings({
    configuration: {
      provider: "claude",
      accountProfile: copiedId,
      model: "claude-sonnet-4-6",
      effort: "",
      mode: "build",
      permission: "required",
      worktree: "",
    },
    accountsByKernel: { "k-home": [] },
  })
  assert.equal(parameterRows().has("Account"), false)
  assert.equal(document.body.textContent?.includes("copy-"), false)
  await view.cleanup()

  // 2. Profile whose own label is still an internal copy-... id is hidden
  view = await renderNodeSettings({
    configuration: {
      provider: "claude",
      accountProfile: copiedId,
      model: "claude-sonnet-4-6",
      effort: "",
      mode: "build",
      permission: "required",
      worktree: "",
    },
    accountsByKernel: {
      "k-home": [makeAccount({ provider: "claude", profile_id: copiedId, label: copiedId })],
    },
  })
  assert.equal(parameterRows().has("Account"), false)
  assert.equal(document.body.textContent?.includes("copy-"), false)
  await view.cleanup()

  // 3. Unconfigured (not_configured) account profile is treated as no account
  view = await renderNodeSettings({
    configuration: {
      provider: "claude",
      accountProfile: "default",
      model: "claude-sonnet-4-6",
      effort: "",
      mode: "build",
      permission: "required",
      worktree: "",
    },
    accountsByKernel: {
      "k-home": [makeAccount({ provider: "claude", profile_id: "default", label: "Default", is_default: true, auth_state: "not_configured" })],
    },
  })
  assert.equal(parameterRows().has("Account"), false)
  await view.cleanup()

  // 4. Step with no agent_id omits Account row
  view = await renderNodeSettings({
    node: { agent_id: undefined },
    configuration: null,
    accountsByKernel: {
      "k-home": [makeAccount({ provider: "claude", profile_id: "default", label: "Personal", is_default: true })],
    },
  })
  t.after(view.cleanup)
  assert.equal(parameterRows().has("Account"), false)
})

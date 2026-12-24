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
import type { WorkflowSession } from "./workflow-session.js"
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
  readonly configuration: PromptAgentConfiguration | null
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

  const navigator = {
    kernels: store({
      byId: {
        "k-home": { id: "k-home", name: "Laptop", link: { state: "ready", protocol: 1090 }, availability: { listed: true }, connectivity: { state: "connected" } },
        "k-worker": { id: "k-worker", name: "Server", link: { state: "ready", protocol: 1090 }, availability: { listed: true }, connectivity: { state: "connected" } },
      },
      order: ["k-home", "k-worker"],
    }),
    launch: store({ byKernel }),
    warmLaunch: () => {},
    stops: { turns: store([]), ends: store([]), stop: async () => {} },
    prompts: {
      failures: store([]),
      configuration: async () => options.configuration,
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

  await act(async () => {
    root.render(
      <NodeSettings
        node={node}
        workflow={workflow}
        agent={options.agent}
        controller={controller}
        room={room}
        navigator={navigator}
        kernelId={kernelId}
        roomId="room-1"
      />,
    )
    await Promise.resolve()
  })

  return async () => {
    await act(async () => root.unmount())
    host.remove()
  }
}

test.beforeEach(() => {
  setProviderRegistry([
    { id: "claude", display_name: "Claude", backends: [{ id: "claude", label: "Claude" }], hosts_third_party_models: false },
    { id: "codex", display_name: "Codex", backends: [{ id: "codex", label: "Codex" }], hosts_third_party_models: false },
  ])
})

test("shows plain Account row with provider and human account name from Accounts catalog, with no warning", async (t) => {
  const cleanup = await renderNodeSettings({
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
  t.after(cleanup)

  const rows = parameterRows()
  assert.equal(rows.get("Provider"), "claude")
  assert.equal(rows.get("Account"), "Claude · Personal")
  assert.equal(rows.get("Model"), "claude-opus-4-6")
  assert.equal(document.querySelector('[role="alert"]'), null)
  const dl = document.querySelector("dl.workflow-node-parameters")!
  assert.equal(dl.querySelector("[data-warning], .warning, .ap-warning"), null)
})

test("resolves copied internal profile id to its Accounts page label and never prints copy-...", async (t) => {
  const copiedId = "copy-069b9acbfe8818eef486256297cdc490e142836b"
  const cleanup = await renderNodeSettings({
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
      "k-worker": [
        makeAccount({ provider: "claude", profile_id: copiedId, label: "Work" }),
      ],
    },
  })
  t.after(cleanup)

  const rows = parameterRows()
  assert.equal(rows.get("Account"), "Claude · Work")
  assert.equal(document.body.textContent?.includes("copy-"), false)
})

test("omits Account row when profile id is unmatched, internal-only, or step has no configured account", async (t) => {
  const copiedId = "copy-069b9acbfe8818eef486256297cdc490e142836b"

  // 1. Unmatched copied internal id must not leak copy-...
  let cleanup = await renderNodeSettings({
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
  await cleanup()

  // 2. Profile whose own label is still an internal copy-... id is hidden
  cleanup = await renderNodeSettings({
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
  await cleanup()

  // 3. Unconfigured (not_configured) account profile is treated as no account
  cleanup = await renderNodeSettings({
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
  await cleanup()

  // 4. Step with no agent_id omits Account row
  cleanup = await renderNodeSettings({
    node: { agent_id: undefined },
    configuration: null,
    accountsByKernel: {
      "k-home": [makeAccount({ provider: "claude", profile_id: "default", label: "Personal", is_default: true })],
    },
  })
  t.after(cleanup)
  assert.equal(parameterRows().has("Account"), false)
})

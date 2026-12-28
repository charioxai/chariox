// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { AgentLeftRoom, type AgentRef, type KernelId, type Navigator, type PromptAgentConfiguration } from "@chariox/terminal-domain"
import { useAgentConfiguration, type AgentConfigurationState } from "./use-agent-configuration.js"

const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "room-1", agentId: "agent-1" }
const baseConfig: PromptAgentConfiguration = {
  provider: "opencode",
  accountProfile: "default",
  model: "opencode/big-pickle",
  effort: "",
  mode: "build",
  permission: "required",
  worktree: "",
  workspaceId: "/tmp/work",
}

function makeNavigator(options: {
  readonly snapshot?: PromptAgentConfiguration | null
  readonly configuration: (target: AgentRef, force?: boolean) => Promise<PromptAgentConfiguration>
}) {
  const warmed: unknown[][] = []
  const remembered: PromptAgentConfiguration[] = []
  const emptySub = () => () => {}
  const navigator = {
    launch: { get: () => ({ byKernel: {} }), subscribe: emptySub },
    kernels: { get: () => ({ order: [], byId: {} }), subscribe: emptySub },
    warmLaunch: (...args: unknown[]) => { warmed.push(args) },
    rememberAgentConfiguration: (_a: AgentRef, config: PromptAgentConfiguration) => { remembered.push(config) },
    prompts: {
      configurationSnapshot: () => options.snapshot ?? null,
      configuration: options.configuration,
      withPendingSettings: (_a: AgentRef, c: PromptAgentConfiguration) => c,
      pendingSettings: { get: () => new Map(), subscribe: emptySub },
      afterTurn: { get: () => new Map(), subscribe: emptySub },
      configurationChanges: { get: () => null, subscribe: emptySub },
    },
  } as unknown as Navigator
  return { navigator, warmed, remembered }
}

test("useAgentConfiguration reads agent config, warms launch, and remembers it", async t => {
  const calls: { force?: boolean }[] = []
  const { navigator, warmed, remembered } = makeNavigator({
    configuration: async (_target, force) => {
      calls.push({ force })
      return baseConfig
    },
  })
  let latest: AgentConfigurationState | null = null
  function Probe() {
    latest = useAgentConfiguration(navigator, agent, true)
    return null
  }
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => { root.render(<Probe />) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })

  assert.equal(calls.length, 1)
  assert.equal(calls[0]!.force, false)
  assert.equal(latest!.readFailed, false)
  assert.equal(latest!.config?.model, "opencode/big-pickle")
  assert.equal(remembered.length, 1)
  assert.ok(warmed.length >= 2)
})

test("useAgentConfiguration returns given config without polling when disabled", async t => {
  let called = 0
  const { navigator } = makeNavigator({
    configuration: async () => {
      called++
      return baseConfig
    },
  })
  let latest: AgentConfigurationState | null = null
  function Probe() {
    latest = useAgentConfiguration(navigator, agent, false, baseConfig)
    return null
  }
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => { root.render(<Probe />) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })

  assert.equal(called, 0)
  assert.equal(latest!.config?.model, "opencode/big-pickle")
  assert.equal(latest!.readFailed, false)
})

test("useAgentConfiguration stops polling and marks readFailed on AgentLeftRoom", async t => {
  let calls = 0
  const { navigator } = makeNavigator({
    configuration: async () => {
      calls++
      throw new AgentLeftRoom()
    },
  })
  let latest: AgentConfigurationState | null = null
  function Probe() {
    latest = useAgentConfiguration(navigator, agent, true)
    return null
  }
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => { root.render(<Probe />) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })

  assert.equal(calls, 1)
  assert.equal(latest!.readFailed, true)
  assert.equal(latest!.config, null)
})

test("useAgentConfiguration marks readFailed on failure and resets when agent changes", async t => {
  const { navigator } = makeNavigator({
    configuration: async target => {
      if (target.agentId === "agent-1") throw new Error("machine is offline")
      return baseConfig
    },
  })
  let latest: AgentConfigurationState | null = null
  function Probe({ target }: { readonly target: AgentRef }) {
    latest = useAgentConfiguration(navigator, target, true)
    return null
  }
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => { root.render(<Probe target={agent} />) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  assert.equal(latest!.readFailed, true)

  await act(async () => { root.render(<Probe target={{ ...agent, agentId: "agent-2" }} />) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  assert.equal(latest!.readFailed, false)
  assert.equal(latest!.config?.model, "opencode/big-pickle")
})

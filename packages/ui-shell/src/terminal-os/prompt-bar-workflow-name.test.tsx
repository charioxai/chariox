// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type ClientStorage, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { initialShellState, openWindow, type ShellState } from "@chariox/terminal-os-model"
import { DataProvider } from "./data/data-context.js"
import { PromptBar } from "./prompt-bar.js"
import { SelectedMachineContext } from "./selected-machine.js"

const kernelId = "k1" as KernelId
const rawAgentId = "agent-f2809215cea135fd5ec59018955632c6"

function workflowState(selectedNodeId: string): ShellState {
  const base = initialShellState()
  return openWindow(base, {
    id: "tab-wf",
    kind: "workflow",
    title: "daily_brief",
    kernel: kernelId,
    roomId: "room-1",
    workflowId: "wf-1",
    selectedNodeId,
  })
}

async function renderWorkflowPromptBar(
  t: TestContext,
  options: {
    readonly nodeId?: string
    readonly nodeName: string
    readonly nodeAgentId: string | null
    readonly listedAgents: readonly { readonly id: string; readonly name: string; readonly hidden?: boolean; readonly working?: boolean }[]
  },
) {
  const nodeId = options.nodeId ?? "node-1"
  const emptyArr = { get: () => [] as const, subscribe: () => () => {} }
  const emptyMap = { get: () => new Map(), subscribe: () => () => {} }
  const navigator = {
    directoryPhase: { get: () => ({ state: "ready" as const }), subscribe: () => () => {} },
    kernels: {
      get: () => ({
        order: [kernelId],
        byId: {
          [kernelId]: {
            id: kernelId,
            name: "studio",
            listed: true,
            connectivity: { state: "connected" },
            link: { state: "ready", protocol: 1100 },
          },
        },
      }),
      subscribe: () => () => {},
    },
    rooms: {
      get: () => ({
        byKernel: {
          [kernelId]: {
            phase: { state: "ready" },
            rooms: [{ id: "room-1", title: "launch_plan" }],
          },
        },
      }),
      subscribe: () => () => {},
    },
    agents: {
      get: () => ({ [kernelId]: { "room-1": options.listedAgents } }),
      subscribe: () => () => {},
    },
    launch: { get: () => ({ byKernel: {} }), subscribe: () => () => {} },
    stops: { turns: emptyArr, ends: emptyArr, stop: async () => {} },
    prompts: {
      workflowNodes: async () => [{ id: nodeId, name: options.nodeName, agentId: options.nodeAgentId }],
      configuration: async () => null,
      configurationSnapshot: () => null,
      withPendingSettings: (_a: unknown, c: unknown) => c,
      pending: emptyArr,
      pendingDeletes: emptyArr,
      failures: emptyArr,
      settingRefusals: emptyArr,
      queueChanges: emptyArr,
      configurationChanges: { get: () => null, subscribe: () => () => {} },
      pendingSettings: emptyMap,
      afterTurn: emptyMap,
      removedNow: () => false,
    },
    usage: { get: () => null, subscribe: () => () => {} },
    requestKernel: async () => ({}),
    watchKernelResource: () => () => {},
  } as unknown as Navigator

  const store = createDataStore({ principal: "person-1", persistence: null })
  const shell = document.createElement("div")
  shell.className = "shell"
  document.body.append(shell)
  const root = createRoot(shell)
  const storage: ClientStorage = { read: () => undefined, write: () => ({ saved: true }), remove: () => {} } as unknown as ClientStorage
  t.after(async () => {
    await act(async () => { root.unmount() })
    shell.remove()
  })

  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <SelectedMachineContext.Provider value={{ kernel: null, select: () => {} }}>
          <PromptBar
            exposed={false}
            navigator={navigator}
            state={workflowState(nodeId)}
            storage={storage}
            principal="person-1"
            shellPerson={{ current: { picks: 0, acting: false } }}
            openRoom={async () => {}}
            notify={() => {}}
            openDictationSettings={() => {}}
            openAccounts={() => {}}
            creation={{ begin: () => {}, progress: () => {}, finish: () => {}, fail: () => {}, cancel: () => {} } as never}
            dictationRecorder={undefined}
            capture={undefined}
            notes={undefined}
            request={null}
          />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  const input = shell.querySelector<HTMLTextAreaElement>("[data-prompt-input]")
  assert.ok(input, "PromptBar renders textarea")
  return input
}

test("Row 2491: workflow node prompt bar resolves raw internal agent ID to the agent's human name", async t => {
  const input = await renderWorkflowPromptBar(t, {
    nodeName: rawAgentId,
    nodeAgentId: rawAgentId,
    listedAgents: [{ id: rawAgentId, name: "agent-1" }],
  })
  assert.equal(input.placeholder, "Message agent-1…")
})

test("Row 2491: workflow node prompt bar preserves explicit human node aliases", async t => {
  const input = await renderWorkflowPromptBar(t, {
    nodeName: "Review",
    nodeAgentId: rawAgentId,
    listedAgents: [{ id: rawAgentId, name: "agent-1" }],
  })
  assert.equal(input.placeholder, "Message Review…")
})

test("Row 2491: workflow node prompt bar falls back to selected node when agent alias is unavailable and node label is a raw ID", async t => {
  const input = await renderWorkflowPromptBar(t, {
    nodeName: rawAgentId,
    nodeAgentId: rawAgentId,
    listedAgents: [],
  })
  assert.equal(input.placeholder, "Message selected node…")
})

test("Row 2491: workflow node prompt bar falls back to selected node when node name equals node id and agent alias is unavailable", async t => {
  const shortIdInput = await renderWorkflowPromptBar(t, {
    nodeId: "node-1",
    nodeName: "node-1",
    nodeAgentId: null,
    listedAgents: [],
  })
  assert.equal(shortIdInput.placeholder, "Message selected node…")

  const rawNodeIdInput = await renderWorkflowPromptBar(t, {
    nodeId: "node-01a1cf196da00002",
    nodeName: "node-01a1cf196da00002",
    nodeAgentId: rawAgentId,
    listedAgents: [],
  })
  assert.equal(rawNodeIdInput.placeholder, "Message selected node…")
})

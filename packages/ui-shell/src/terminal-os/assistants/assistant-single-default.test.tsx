// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  assistantKey,
  createStore,
  defaultAssistantOf,
  type KernelId,
  type Navigator,
  type OutlineKernel,
  type PersonAssistantRow,
} from "@chariox/terminal-domain"
import type { WindowTab } from "@chariox/terminal-os-model"
import { AssistantsMenuSection } from "../agents-panel/agents-panel-parts.js"
import { AssistantsWindow } from "./assistants-window.js"

const kMac = "k-mac" as KernelId
const kB3 = "k-b3" as KernelId

const kernels: readonly OutlineKernel[] = [
  { id: kMac, name: "Mac Studio", machineName: "Mac Studio", availability: { listed: true, reachable: true, status: "connected" }, rooms: [] } as unknown as OutlineKernel,
  { id: kB3, name: "b3", machineName: "b3", availability: { listed: true, reachable: true, status: "connected" }, rooms: [] } as unknown as OutlineKernel,
]

const assistantsAcrossMachines: readonly PersonAssistantRow[] = [
  {
    id: "a-b3",
    kernel_id: kB3,
    machine: "b3",
    unreachable: false,
    name: "Assistant 2",
    is_default: true,
    default_since_ms: 2_000,
    status: "idle",
    provider: "codex",
    model: "gpt-5",
    account_profile: null,
    last_active_ms: 2_000,
    session_id: null,
    agent_id: null,
  },
  {
    id: "a-mac",
    kernel_id: kMac,
    machine: "Mac Studio",
    unreachable: false,
    name: "Assistant",
    is_default: true,
    default_since_ms: 1_000,
    status: "idle",
    provider: "claude",
    model: "claude-opus-4-6",
    account_profile: null,
    last_active_ms: 1_000,
    session_id: null,
    agent_id: null,
  },
]

const stubNavigator = {
  kernels: createStore({ order: [kMac, kB3], byId: {} }),
  launch: createStore({ byKernel: {} }),
  stops: { turns: createStore([]) },
  prompts: {
    creationIssues: createStore({}),
    pending: createStore([]),
    failures: createStore([]),
    settingRefusals: createStore([]),
    shown: () => {},
    dismissFailure: () => {},
  },
  openRoom: () => { throw new Error("unexpected openRoom") },
} as unknown as Navigator

const tab: WindowTab = {
  id: "t-asst",
  kind: "feature",
  feature: { id: "assistants" },
  title: "Assistants",
}

test("row 2393: AssistantsWindow shows Default on exactly one assistant across machines and offers Set as default on older machine defaults", async t => {
  const prevRaf = window.requestAnimationFrame
  const prevCaf = window.cancelAnimationFrame
  window.requestAnimationFrame = cb => Number(setTimeout(() => cb(Date.now()), 0))
  window.cancelAnimationFrame = id => clearTimeout(id)
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCaf
  })

  const setDefaultCalls: string[] = []
  const clearDefaultCalls: string[] = []
  const renderWith = async (selectedKey: string) => {
    await act(async () => {
      root.render(
        <AssistantsWindow
          tab={tab}
          navigator={stubNavigator}
          kernels={kernels}
          assistants={assistantsAcrossMachines}
          selectedKey={selectedKey}
          focused
          onSelect={() => {}}
          onCreate={() => {}}
          onSetDefault={key => setDefaultCalls.push(key)}
          onClearDefault={key => clearDefaultCalls.push(key)}
          sessionFor={() => null}
        />,
      )
    })
  }

  // 1) Selecting the newest default across machines (b3)
  await renderWith(assistantKey(assistantsAcrossMachines[0]!))
  const defaultTags = [...host.querySelectorAll(".assistant-window-row-default")]
  assert.equal(defaultTags.length, 1, "exactly one row in the Assistants list may show Default")
  const b3Row = host.querySelector<HTMLElement>(`[data-assistant-item="${assistantKey(assistantsAcrossMachines[0]!)}"]`)!
  const macRow = host.querySelector<HTMLElement>(`[data-assistant-item="${assistantKey(assistantsAcrossMachines[1]!)}"]`)!
  assert.ok(b3Row.querySelector(".assistant-window-row-default"), "newest default_since_ms row shows Default")
  assert.equal(macRow.querySelector(".assistant-window-row-default"), null, "older machine default must not show Default")
  assert.match(b3Row.getAttribute("aria-label") ?? "", /, default$/, "default row aria-label marks default")
  assert.doesNotMatch(macRow.getAttribute("aria-label") ?? "", /, default$/, "non-default row aria-label must not mark default")
  assert.ok(host.querySelector("[data-assistant-default-badge]"), "footer marks the winning person default")
  assert.equal(host.querySelector('[data-action="set-default-assistant"]'), null)
  const clearBtn = host.querySelector<HTMLButtonElement>('[data-action="clear-default-assistant"]')
  assert.ok(clearBtn, "footer offers Clear default on the winning person default")
  await act(async () => clearBtn.click())
  assert.deepEqual(clearDefaultCalls, [assistantKey(assistantsAcrossMachines[0]!)])

  // 2) Selecting the older machine's assistant (Mac Studio, whose own kernel still has is_default=true)
  await renderWith(assistantKey(assistantsAcrossMachines[1]!))
  assert.equal(host.querySelectorAll(".assistant-window-row-default").length, 1, "still exactly one Default row when older machine default is selected")
  assert.equal(host.querySelector("[data-assistant-default-badge]"), null, "footer must not show Default assistant for superseded machine default")
  const setBtn = host.querySelector<HTMLButtonElement>('[data-action="set-default-assistant"]')
  assert.ok(setBtn, "footer must offer Set as default so the person can promote the older machine's assistant")
  await act(async () => setBtn.click())
  assert.deepEqual(setDefaultCalls, [assistantKey(assistantsAcrossMachines[1]!)])
})

test("row 2393: AssistantsMenuSection shows Default on at most one assistant across machines, including when filtered to another machine", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  const winner = defaultAssistantOf(assistantsAcrossMachines)!
  const winnerKey = assistantKey(winner)

  // Unfiltered list with two per-kernel defaults
  await act(async () => {
    root.render(
      <AssistantsMenuSection
        rows={assistantsAcrossMachines}
        totalCount={assistantsAcrossMachines.length}
        machineLabel="All"
        machineFiltered={false}
        machineMenuOpen={false}
        selectedKey={null}
        emptyText={null}
        now={10_000}
      />,
    )
  })
  assert.equal(host.querySelectorAll(".assistant-default-tag").length, 1, "unfiltered AgentsPanel Assistants section must show Default on exactly one row")
  assert.ok(host.querySelector(`[data-assistant="${winnerKey}"] .assistant-default-tag`), "newest default across machines carries the Default badge")
  assert.equal(host.querySelector(`[data-assistant="${assistantKey(assistantsAcrossMachines[1]!)}"] .assistant-default-tag`), null, "older machine default has no Default badge")

  // Filtered to Mac Studio while b3 holds the person-wide default
  await act(async () => {
    root.render(
      <AssistantsMenuSection
        rows={[assistantsAcrossMachines[1]!]}
        totalCount={1}
        machineLabel="Mac Studio"
        machineFiltered
        machineMenuOpen={false}
        selectedKey={null}
        defaultAssistantKey={winnerKey}
        emptyText={null}
        now={10_000}
      />,
    )
  })
  assert.equal(host.querySelectorAll(".assistant-default-tag").length, 0, "filtered list for a non-winning machine must not falsely show Default")
})

test("row 2739: after default clear, AssistantsWindow and AssistantsMenuSection show no Default tag and no banner or question", async t => {
  const prevRaf = window.requestAnimationFrame
  const prevCaf = window.cancelAnimationFrame
  window.requestAnimationFrame = cb => Number(setTimeout(() => cb(Date.now()), 0))
  window.cancelAnimationFrame = id => clearTimeout(id)
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCaf
  })

  const clearedRows: readonly PersonAssistantRow[] = assistantsAcrossMachines.map(row => ({
    ...row,
    is_default: false,
    default_since_ms: null,
  }))

  await act(async () => {
    root.render(
      <>
        <AssistantsWindow
          tab={tab}
          navigator={stubNavigator}
          kernels={kernels}
          assistants={clearedRows}
          selectedKey={assistantKey(clearedRows[1]!)}
          focused
          onSelect={() => {}}
          onCreate={() => {}}
          onSetDefault={() => {}}
          onClearDefault={() => {}}
          sessionFor={() => null}
        />
        <AssistantsMenuSection
          rows={clearedRows}
          totalCount={clearedRows.length}
          machineLabel="All"
          machineFiltered={false}
          machineMenuOpen={false}
          selectedKey={null}
          emptyText={null}
          now={10_000}
        />
      </>,
    )
  })

  assert.equal(host.querySelectorAll(".assistant-window-row-default").length, 0)
  assert.equal(host.querySelectorAll(".assistant-default-tag").length, 0)
  assert.equal(host.querySelector("[data-assistant-default-badge]"), null)
  assert.equal(host.querySelector('[data-action="clear-default-assistant"]'), null)
  assert.ok(host.querySelector('[data-action="set-default-assistant"]'))
  assert.equal(host.querySelector('[role="dialog"], [role="alertdialog"]'), null)
})

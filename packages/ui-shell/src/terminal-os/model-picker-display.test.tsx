// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1167: Consistent clean model display names across Desktop (ModelChooser) and Phone
// (PhoneModelSheet) with no mixed "Claude ..." prefix inside Claude groups and no raw model IDs.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { cleanup, render } from "@testing-library/react"
import {
  clearProviderRegistry,
  registeredProviders,
  setProviderRegistry,
  type KernelId,
  type KernelLaunch,
  type Navigator,
  type ProviderCatalog,
  type ProviderRegistryEntry,
} from "@chariox/terminal-domain"

import { ModelChooser } from "./model-chooser.js"
import PhoneModelSheet from "./phone-model-sheet.js"

test.afterEach(cleanup)

const stagingRegistry: readonly ProviderRegistryEntry[] = [
  {
    id: "claude",
    display_name: "Claude",
    backends: [
      { id: "claude-headless", label: "Claude" },
      { id: "claude-p", label: "Claude interactive" },
    ],
    hosts_third_party_models: false,
  },
  {
    id: "opencode",
    display_name: "OpenCode",
    backends: [{ id: "opencode", label: "OpenCode" }],
    hosts_third_party_models: true,
  },
]

const claudeModels = {
  "claude-fable-5": { id: "claude-fable-5", name: "Claude Fable 5", status: "active" as const, variants: { high: {} } },
  "claude-fable-5-1": { id: "claude-fable-5-1", name: "Claude Fable 5.1", status: "active" as const, variants: { high: {} } },
  "claude-haiku-4-5": { id: "claude-haiku-4-5", name: "Claude Haiku 4.5", status: "active" as const, variants: { high: {} } },
  "claude-haiku-5-5": { id: "claude-haiku-5-5", name: "Claude Haiku 5.5", status: "active" as const, variants: { high: {} } },
  "claude-opus-4-7": { id: "claude-opus-4-7", name: "Claude Opus 4.7", status: "active" as const, variants: { high: {} } },
  "claude-opus-4-8": { id: "claude-opus-4-8", name: "Claude Opus 4.8", status: "active" as const, variants: { high: {} } },
  "claude-opus-5-5": { id: "claude-opus-5-5", name: "Claude Opus 5.5", status: "active" as const, variants: { high: {} } },
  "claude-sonnet-4-6": { id: "claude-sonnet-4-6", name: "Claude Sonnet 4.6", status: "active" as const, variants: { high: {} } },
  "claude-sonnet-5": { id: "claude-sonnet-5", name: "Claude Sonnet 5", status: "active" as const, variants: { high: {} } },
  "claude-sonnet-5-5": { id: "claude-sonnet-5-5", name: "Claude Sonnet 5.5", status: "active" as const, variants: { high: {} } },
}

const expectedClaudeLabels = [
  "Fable 5",
  "Fable 5.1",
  "Haiku 4.5",
  "Haiku 5.5",
  "Opus 4.7",
  "Opus 4.8",
  "Opus 5.5",
  "Sonnet 4.6",
  "Sonnet 5",
  "Sonnet 5.5",
]

function buildLaunch(singleProvider = false): KernelLaunch {
  const catalog: ProviderCatalog = singleProvider
    ? {
        connected: ["claude-headless"],
        default: { "claude-headless": "claude-sonnet-5-5" },
        all: [{ id: "claude-headless", name: "Claude", models: claudeModels }],
      }
    : {
        connected: ["claude-headless", "claude-p", "openai", "opencode", "opencode-go"],
        default: { "claude-headless": "claude-sonnet-5-5", "claude-p": "claude-sonnet-5-5", opencode: "gpt-5.4" },
        all: [
          { id: "claude-headless", name: "Claude", models: claudeModels },
          { id: "claude-p", name: "Claude interactive", models: claudeModels },
          { id: "openai", name: "OpenAI", models: { "gpt-5.4": { id: "gpt-5.4", name: "GPT-5.4", status: "active", variants: { high: {} } } } },
          { id: "opencode-go", name: "OpenCode Go", models: { "gpt-5.4": { id: "gpt-5.4", name: "GPT-5.4", status: "active", variants: { high: {} } } } },
          { id: "opencode", name: "OpenCode Zen", models: { "gpt-5.4": { id: "gpt-5.4", name: "GPT-5.4", status: "active", variants: { high: {} } } } },
        ],
      }
  return {
    target: { workspace_id: "/repo", worktree_id: "/repo", directory: "/repo", repository_state: "ready" },
    defaults: { provider: "claude-headless", model: "claude-sonnet-5-5", effort: "high" },
    catalog: { catalog, accounts: null, revisions: null },
    projects: [{ id: "p1", name: "Main", kind: "default", workspace_id: "/repo", status: "active" }],
    worktrees: { workspaceId: "/repo", list: [{ path: "/repo", branch: "main", label: null, current: true }], empty: false },
  }
}

test("Row 1167: Desktop ModelChooser shows uniform clean names in both Claude groups with zero Claude prefix", async t => {
  const previous = registeredProviders()
  clearProviderRegistry()
  setProviderRegistry(stagingRegistry)
  t.after(() => {
    clearProviderRegistry()
    setProviderRegistry(previous)
  })

  const anchor = document.createElement("button")
  document.body.appendChild(anchor)
  t.after(() => anchor.remove())

  // Row 1416: the model list offers one execution mode per provider family (the agent's own); the other
  // Claude mode is chosen in the separate Execution mode control. Render each Claude mode in turn.
  for (const [backend, heading, other] of [["claude-headless", "Claude", "Claude interactive"], ["claude-p", "Claude interactive", "Claude"]] as const) {
    let view: ReturnType<typeof render> | undefined
    await act(async () => {
      view = render(
        <ModelChooser
          anchor={anchor}
          launch={buildLaunch(false)}
          selectedProvider={backend}
          selectedModel="claude-sonnet-5-5"
          onClose={() => {}}
          onChoose={() => {}}
        />,
      )
    })

    const sections = [...document.querySelectorAll<HTMLElement>(".model-chooser-section")]
    const section = sections.find(el => el.querySelector(".choice-section-label")?.textContent === heading)
    assert.ok(section, `missing desktop section "${heading}"`)
    const labels = [...section.querySelectorAll<HTMLButtonElement>("[role='menuitemradio'] > span")].map(el => el.textContent)
    assert.deepEqual(labels, expectedClaudeLabels, `${heading} must render uniform names without mixed "Claude " prefix`)
    assert.equal(sections.some(el => el.querySelector(".choice-section-label")?.textContent === other), false, `${other} stays out of the model list while ${heading} is the execution mode`)
    view?.unmount()
  }
})

test("Row 1167: PhoneModelSheet renders clean display names with zero raw model IDs across multi-provider and single-provider catalogs", async t => {
  const previous = registeredProviders()
  clearProviderRegistry()
  setProviderRegistry(stagingRegistry)
  t.after(() => {
    clearProviderRegistry()
    setProviderRegistry(previous)
  })

  const host = document.createElement("div")
  document.body.appendChild(host)
  t.after(() => host.remove())

  const kernelId = "k1" as KernelId
  const makeStore = <T,>(value: T) => ({ get: () => value, subscribe: () => () => {} })
  const makeNav = (launch: KernelLaunch) => ({
    kernels: makeStore({ byId: { [kernelId]: { id: kernelId, name: "ns3042610", machineName: "ns3042610", connectivity: { state: "connected", protocol: 1041 } } }, order: [kernelId] }),
    launch: makeStore({ byKernel: { [kernelId]: launch } }),
    directoryPhase: makeStore("ready"),
    rooms: makeStore({ rooms: [] }),
    slices: makeStore({ [kernelId]: [] }),
    ensureLaunch: () => {},
    ensureAccountCatalog: () => {},
  } as unknown as Navigator)

  const renderSheet = (provider: string) => (
    <PhoneModelSheet
      mode="newRoom"
      host={host}
      navigator={makeNav(buildLaunch(false))}
      kernel={kernelId}
      selection={{ kernel: kernelId, picks: { provider, model: "claude-sonnet-5-5" } }}
      change={() => {}}
      picked={() => {}}
      openNewRoom={() => {}}
      onClose={() => {}}
    />
  )
  // Row 1416: one Claude execution mode is listed at a time (the selected one); render each in turn.
  const view = render(renderSheet("claude-p"))
  for (const [backend, heading] of [["claude-p", "Claude interactive"], ["claude-headless", "Claude"]] as const) {
    view.rerender(renderSheet(backend))
    const groups = [...host.querySelectorAll<HTMLElement>(".phone-model-sheet-group")]
    const group = groups.find(el => el.querySelector(".phone-model-sheet-section-label")?.textContent === heading)
    assert.ok(group, `missing phone section "${heading}"`)
    const rows = [...group.querySelectorAll<HTMLButtonElement>(".phone-model-sheet-row[data-sheet-model]")]
    assert.deepEqual(
      rows.map(row => row.querySelector("strong")?.textContent),
      expectedClaudeLabels,
      `phone ${heading} must show uniform clean model names`,
    )
    assert.deepEqual(
      rows.map(row => row.querySelector(".phone-model-sheet-caption")?.textContent ?? null),
      expectedClaudeLabels.map(() => null),
      `phone ${heading} must not leak raw model IDs or repeat the section heading`,
    )
  }

  // OpenCode services keep distinct human-readable service captions without raw model IDs.
  const gptRows = [...host.querySelectorAll<HTMLButtonElement>(".phone-model-sheet-row[data-sheet-model]")]
    .filter(row => row.querySelector("strong")?.textContent === "GPT-5.4")
  assert.deepEqual(
    gptRows.map(row => row.querySelector(".phone-model-sheet-caption")?.textContent),
    ["OpenCode · OpenAI", "OpenCode Go", "OpenCode Zen"],
    "OpenCode multi-service rows show clean service captions with zero raw model slugs",
  )

  const allVisibleText = host.textContent ?? ""
  for (const rawId of ["claude-fable-5", "claude-fable-5-1", "claude-sonnet-5", "claude-sonnet-4-6", "openai/gpt-5.4", "opencode-go/gpt-5.4", "opencode/gpt-5.4"]) {
    assert.equal(allVisibleText.includes(rawId), false, `phone picker must never render raw model id "${rawId}"`)
  }

  // Single-provider ungrouped sheet shows the human provider label (never raw model id).
  view.rerender(
    <PhoneModelSheet
      mode="newRoom"
      host={host}
      navigator={makeNav(buildLaunch(true))}
      kernel={kernelId}
      selection={{ kernel: kernelId, picks: { provider: "claude-headless", model: "claude-sonnet-5-5" } }}
      change={() => {}}
      picked={() => {}}
      openNewRoom={() => {}}
      onClose={() => {}}
    />,
  )
  const singleRows = [...host.querySelectorAll<HTMLButtonElement>(".phone-model-sheet-row[data-sheet-model]")]
  assert.equal(singleRows[0]?.querySelector("strong")?.textContent, "Fable 5")
  assert.equal(singleRows[0]?.querySelector(".phone-model-sheet-caption")?.textContent, "Claude")
  assert.equal((host.textContent ?? "").includes("claude-fable-5"), false)
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"

import {
  clearProviderRegistry,
  registeredProviders,
  setProviderRegistry,
  type AgentRef,
  type ClientStorage,
  type KernelId,
  type KernelLaunch,
  type NewRoomPicks,
  type ProviderRegistryEntry,
} from "@chariox/terminal-domain"
import { AgentChoices, useAgentSettings } from "./agent-settings.js"
import { loadingPatience } from "./loading-patience.js"
import { ModelChooser } from "./model-chooser.js"
import { NewRoom } from "./new-room.js"
import { NewRoomPromptSettings } from "./new-room-prompt-settings.js"
import PhoneModelSheet from "./phone-model-sheet.js"
import { promptBarStyles } from "./prompt-bar-styles.js"
import { SelectedMachineContext } from "./selected-machine.js"

const testRegistry: readonly ProviderRegistryEntry[] = [
  {
    id: "claude",
    display_name: "Claude",
    backends: [{ id: "claude-p", label: "Claude" }],
    hosts_third_party_models: false,
  },
]

const model = (id: string, variants: string[] = []) => [id, { id, name: id, status: "active", variants: Object.fromEntries(variants.map(variant => [variant, {}])) }] as const
const account = (provider: string, profile_id: string, label: string, is_default: boolean, auth_state: "authenticated" | "not_configured") => ({
  owner_user_id: "u", provider, profile_id, label, origin: "default" as const, is_default, auth_state,
})

function makeLaunch(overrides: Partial<KernelLaunch> = {}): KernelLaunch {
  return {
    target: { workspace_id: "/w1", worktree_id: "/w1", directory: "/w1", repository_state: "ready" },
    defaults: { provider: null, model: null, effort: null },
    catalog: {
      catalog: {
        all: [{ id: "claude-p", name: "Claude", models: Object.fromEntries([model("claude-haiku-5-5", ["low"])]) }],
        default: { "claude-p": "claude-haiku-5-5" },
        connected: ["claude-p"],
      },
      accounts: [account("claude", "claude-1", "claude-1", true, "not_configured")],
      revisions: null,
    },
    projects: [{ id: "p1", name: "Main", kind: "default", workspace_id: "/w1", status: "active" }],
    worktrees: { workspaceId: "/w1", list: [{ path: "/w1", branch: "main", label: null, current: true }], empty: false },
    ...overrides,
  }
}

async function mountNewRoom(t: test.TestContext, launch: KernelLaunch, initialPicks?: NewRoomPicks) {
  const previousRegistry = registeredProviders()
  setProviderRegistry(testRegistry)
  t.after(() => {
    if (previousRegistry.length > 0) setProviderRegistry(previousRegistry)
    else clearProviderRegistry()
  })

  const k1Entry = { id: "k1" as KernelId, name: "studio", link: { state: "ready" as const, protocol: 1040 }, availability: { listed: true }, connectivity: { state: "connected" as const } }
  const kState = { byId: { k1: k1Entry }, order: ["k1" as KernelId] }
  const launchState = { byKernel: { k1: launch } }
  const readyDir = { state: "ready" as const }
  const fakeNav = {
    kernels: { get: () => kState, subscribe: () => () => {} },
    launch: { get: () => launchState, subscribe: () => () => {} },
    directoryPhase: { get: () => readyDir, subscribe: () => () => {} },
    prompts: {
      canInviteByLink: false,
      roomName: async () => "w1-1",
      worktrees: async () => ({ list: [], empty: true }),
      roomSlices: async () => [],
      collaborators: async () => [],
      directories: async () => ({ entries: [], exists: true }),
    },
    warmLaunch: () => {},
    reconnectKernel: () => {},
  } as unknown as Parameters<typeof NewRoom>[0]["navigator"]

  const memStorage: ClientStorage = { read: () => undefined, write: () => ({ saved: true }) }
  const host = document.createElement("div")
  host.className = "terminal-os"
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  let closed = 0
  const openedAccounts: string[] = []
  await act(async () => {
    root.render(
      <SelectedMachineContext.Provider value={{ kernel: { id: "k1" as KernelId, name: "studio", connectivity: { state: "connected" }, availability: { listed: true }, projects: [] } as never, select: () => {} }}>
        <NewRoom
          navigator={fakeNav}
          storage={memStorage}
          principal="person-1"
          preferred={"k1" as KernelId}
          initialPicks={initialPicks}
          restored={null}
          begin={() => {}}
          close={() => { closed += 1 }}
          openAccounts={kernelId => { openedAccounts.push(kernelId) }}
        />
      </SelectedMachineContext.Provider>,
    )
    await new Promise(resolve => setTimeout(resolve, 0))
  })

  return { host, get closed() { return closed }, openedAccounts }
}

test("row 2221: New Room explains why Create Room is disabled when the only account is signed out and offers Accounts", async t => {
  const mounted = await mountNewRoom(t, makeLaunch())
  const createBtn = document.querySelector<HTMLButtonElement>(".new-room-popup .create-room-button")
  assert.ok(createBtn, "Create Room button renders")
  assert.equal(createBtn.disabled, true, "Create Room stays disabled when only account is signed out")

  const status = document.querySelector<HTMLElement>('.new-room-popup [data-new-room-status="unready"]')
  assert.ok(status, "unready status explains why Create Room is disabled")
  assert.equal(status.getAttribute("role"), "status")
  assert.match(status.textContent ?? "", /claude-1 needs sign-in\. Sign in through Accounts\./)
  assert.ok(status.id, "unready status has an id for aria-describedby")
  assert.equal(createBtn.getAttribute("aria-describedby"), status.id)

  const accountsBtn = status.querySelector<HTMLButtonElement>("[data-new-room-accounts]")
  assert.ok(accountsBtn, "Accounts shortcut renders alongside signed-out reason")
  assert.equal(accountsBtn.getAttribute("data-ui-action"), "settings.open")
  await act(async () => { accountsBtn.click() })
  assert.deepEqual(mounted.openedAccounts, ["k1"])
  assert.equal(mounted.closed, 1)
})

test("row 2221: non-account create blockers explain the reason without an Accounts button", async t => {
  const signedInLaunch = makeLaunch({
    catalog: {
      ...makeLaunch().catalog!,
      accounts: [account("claude", "claude-1", "claude-1", true, "authenticated")],
    },
  })
  await mountNewRoom(t, signedInLaunch, { project: "new", projectName: "" })
  const createBtn = document.querySelector<HTMLButtonElement>(".new-room-popup .create-room-button")!
  assert.equal(createBtn.disabled, true)
  const status = document.querySelector<HTMLElement>('.new-room-popup [data-new-room-status="unready"]')
  assert.ok(status, "unready status renders for missing new project name")
  assert.match(status.textContent ?? "", /Name the new Project/)
  assert.equal(status.querySelector("[data-new-room-accounts]"), null, "Accounts button is omitted for non-account blockers")
})

test("row 2221: no-provider state explains why Create Room is disabled and offers Accounts", async t => {
  const emptyLaunch = makeLaunch({
    catalog: {
      catalog: { all: [], default: {}, connected: [] },
      accounts: [],
      revisions: null,
    },
  })
  await mountNewRoom(t, emptyLaunch)
  const createBtn = document.querySelector<HTMLButtonElement>(".new-room-popup .create-room-button")!
  assert.equal(createBtn.disabled, true)
  const status = document.querySelector<HTMLElement>('.new-room-popup [data-new-room-status="unready"]')
  assert.ok(status, "unready status renders when no provider is signed in")
  assert.match(status.textContent ?? "", /No provider is signed in on this machine/)
  assert.ok(status.querySelector("[data-new-room-accounts]"), "Accounts button renders when no provider is signed in")
})

test("row 2221: configured provider with no accounts explains why Create Room is disabled and offers Accounts", async t => {
  const noAccountLaunch = makeLaunch({
    defaults: { provider: "claude-p", model: null, effort: null },
    catalog: {
      ...makeLaunch().catalog!,
      accounts: [],
    },
  })
  await mountNewRoom(t, noAccountLaunch)
  const createBtn = document.querySelector<HTMLButtonElement>(".new-room-popup .create-room-button")!
  assert.equal(createBtn.disabled, true)
  const status = document.querySelector<HTMLElement>('.new-room-popup [data-new-room-status="unready"]')
  assert.ok(status, "unready status renders when selected provider has no account")
  assert.match(status.textContent ?? "", /Claude has no account on this machine\. Sign in to it there first/)
  assert.ok(status.querySelector("[data-new-room-accounts]"), "Accounts button renders when provider has no account")
})

test("row 2221: ready New Room hides the unready status and enables Create Room", async t => {
  const readyLaunch = makeLaunch({
    catalog: {
      ...makeLaunch().catalog!,
      accounts: [account("claude", "claude-1", "claude-1", true, "authenticated")],
    },
  })
  await mountNewRoom(t, readyLaunch)
  const createBtn = document.querySelector<HTMLButtonElement>(".new-room-popup .create-room-button")!
  assert.equal(createBtn.disabled, false)
  assert.equal(document.querySelector('.new-room-popup [data-new-room-status="unready"]'), null)
})

test("row 3194: unknown catalog stays pending with delayed reveal CSS, never No model or No accounts", async t => {
  assert.match(promptBarStyles, /@keyframes pending-value-reveal \{ from \{ opacity: 0; \} to \{ opacity: 1; \} \}/)
  assert.match(promptBarStyles, /\.prompt-setting\[data-pending="true"\] > :is\(\.prompt-fit, \.phone-model-trigger-name\)[^}]*animation: pending-value-reveal var\(--motion-120\) ease calc\(var\(--ms\) \* 300\) both;/)

  const unknownLaunch: KernelLaunch = { target: null, defaults: null, catalog: null, projects: null, worktrees: null, refreshing: true }
  const k1Entry = { id: "k1" as KernelId, name: "studio", link: { state: "ready" as const, protocol: 1041 }, availability: { listed: true }, connectivity: { state: "connected" as const } }
  const fakeNav = {
    kernels: { get: () => ({ byId: { k1: k1Entry }, order: ["k1" as KernelId] }), subscribe: () => () => {} },
    launch: { get: () => ({ byKernel: { k1: unknownLaunch } }), subscribe: () => () => {} },
    directoryPhase: { get: () => ({ state: "ready" as const }), subscribe: () => () => {} },
    warmLaunch: () => {},
    reconnectKernel: () => {},
  } as unknown as Parameters<typeof NewRoomPromptSettings>[0]["navigator"]

  for (const phone of [false, true]) {
    const host = document.createElement("div")
    host.className = "terminal-os"
    document.body.appendChild(host)
    const root = createRoot(host)
    await act(async () => {
      root.render(
        <NewRoomPromptSettings
          phone={phone}
          navigator={fakeNav}
          preferred={"k1" as KernelId}
          selection={{ kernel: "k1" as KernelId, picks: {} }}
          change={() => {}}
          picked={() => {}}
          openNewRoom={() => {}}
        />,
      )
    })
    const text = host.textContent ?? ""
    assert.doesNotMatch(text, /No model|No accounts|No provider|None/, `unknown state (phone=${phone}) never says No model/No accounts/None`)
    const pendingChip = host.querySelector<HTMLElement>('[data-pending="true"]')
    assert.equal(pendingChip !== null, true, `unknown state (phone=${phone}) marks pending chip for delayed reveal`)
    await act(async () => root.unmount())
    host.remove()
  }
})

test("row 3194: failed catalog read shows calm sentence with Try again on wide, phone, New Room, and PhoneModelSheet", async t => {
  const failedLaunch: KernelLaunch = {
    target: null,
    defaults: null,
    catalog: null,
    projects: null,
    worktrees: null,
    refreshing: false,
    catalogProblem: "catalog timed out",
  }
  const k1Entry = { id: "k1" as KernelId, name: "studio", link: { state: "ready" as const, protocol: 1041 }, availability: { listed: true }, connectivity: { state: "connected" as const } }
  let reconnected = 0
  let forcedWarms = 0
  const fakeNav = {
    kernels: { get: () => ({ byId: { k1: k1Entry }, order: ["k1" as KernelId] }), subscribe: () => () => {} },
    launch: { get: () => ({ byKernel: { k1: failedLaunch } }), subscribe: () => () => {} },
    directoryPhase: { get: () => ({ state: "ready" as const }), subscribe: () => () => {} },
    warmLaunch: (_k: KernelId, _s?: unknown, _w?: unknown, opts?: { readonly force?: boolean }) => { if (opts?.force) forcedWarms += 1 },
    reconnectKernel: () => { reconnected += 1 },
  } as unknown as Parameters<typeof NewRoomPromptSettings>[0]["navigator"]

  // 1) Wide and phone NewRoomPromptSettings
  for (const phone of [false, true]) {
    const host = document.createElement("div")
    host.className = "terminal-os"
    document.body.appendChild(host)
    const root = createRoot(host)
    await act(async () => {
      root.render(
        <NewRoomPromptSettings
          phone={phone}
          navigator={fakeNav}
          preferred={"k1" as KernelId}
          selection={{ kernel: "k1" as KernelId, picks: {} }}
          change={() => {}}
          picked={() => {}}
          openNewRoom={() => {}}
        />,
      )
    })
    const status = host.querySelector<HTMLElement>('[data-launch-catalog-failed="true"]')
    assert.equal(status !== null, true, `failed status renders (phone=${phone})`)
    assert.match(status?.textContent ?? "", phone ? /Could not load/ : /Could not load models\./)
    assert.doesNotMatch(host.textContent ?? "", /No model|No accounts|Loading…/)
    const retry = host.querySelector<HTMLButtonElement>("[data-new-room-retry]")
    assert.equal(retry !== null, true, `Try again renders (phone=${phone})`)
    assert.match(retry?.textContent ?? "", /Try again/)
    const beforeRe = reconnected
    const beforeWarm = forcedWarms
    await act(async () => { retry!.click() })
    assert.equal(reconnected, beforeRe + 1)
    assert.equal(forcedWarms, beforeWarm + 1)
    await act(async () => root.unmount())
    host.remove()
  }

  // 2) NewRoom popup shows failed sentence + Try again immediately without clearing catalogProblem on mount
  let mountForcedWarms = 0
  const prevReg = registeredProviders()
  setProviderRegistry(testRegistry)
  t.after(() => {
    if (prevReg.length > 0) setProviderRegistry(prevReg)
    else clearProviderRegistry()
  })
  const nrHost = document.createElement("div")
  nrHost.className = "terminal-os"
  document.body.appendChild(nrHost)
  const nrRoot = createRoot(nrHost)
  t.after(async () => {
    await act(async () => nrRoot.unmount())
    nrHost.remove()
  })
  const nrNav = {
    kernels: { get: () => ({ byId: { k1: k1Entry }, order: ["k1" as KernelId] }), subscribe: () => () => {} },
    launch: { get: () => ({ byKernel: { k1: failedLaunch } }), subscribe: () => () => {} },
    directoryPhase: { get: () => ({ state: "ready" as const }), subscribe: () => () => {} },
    prompts: { canInviteByLink: false, roomName: async () => "w1-1", worktrees: async () => ({ list: [], empty: true }), roomSlices: async () => [], collaborators: async () => [], directories: async () => ({ entries: [], exists: true }) },
    warmLaunch: (_k: KernelId, _s?: unknown, _w?: unknown, opts?: { readonly force?: boolean }) => { if (opts?.force) mountForcedWarms += 1 },
    reconnectKernel: () => {},
  } as unknown as Parameters<typeof NewRoom>[0]["navigator"]
  await act(async () => {
    nrRoot.render(
      <SelectedMachineContext.Provider value={{ kernel: { id: "k1" as KernelId, name: "studio", connectivity: { state: "connected" }, availability: { listed: true }, projects: [] } as never, select: () => {} }}>
        <NewRoom navigator={nrNav} storage={{ read: () => undefined, write: () => ({ saved: true }) }} principal="person-1" preferred={"k1" as KernelId} restored={null} begin={() => {}} close={() => {}} openAccounts={() => {}} />
      </SelectedMachineContext.Provider>,
    )
    await new Promise(resolve => setTimeout(resolve, 0))
  })
  assert.equal(mountForcedWarms, 0, "NewRoom mount warms without force so existing catalogProblem is not cleared")
  const retryRow = document.querySelector<HTMLElement>('.new-room-popup [data-new-room-status="cold-retry"]')
  assert.equal(retryRow !== null, true, "NewRoom popup shows failed status immediately on catalogProblem")
  assert.match(retryRow?.textContent ?? "", /Could not load providers and models\./)
  const nrRetryBtn = retryRow?.querySelector<HTMLButtonElement>("[data-new-room-retry]") ?? null
  assert.equal(nrRetryBtn?.textContent, "Try again")
  assert.doesNotMatch(document.querySelector(".new-room-popup")?.textContent ?? "", /No model|No accounts|Loading…/)
  await act(async () => { nrRetryBtn!.click() })
  assert.equal(mountForcedWarms, 1, "Clicking Try again in NewRoom forces catalog retry")

  // 3) PhoneModelSheet never says "No models available" while catalog is unknown or failed
  const sheetHost = document.createElement("div")
  sheetHost.className = "terminal-os"
  document.body.appendChild(sheetHost)
  const sheetRoot = createRoot(sheetHost)
  t.after(async () => {
    await act(async () => sheetRoot.unmount())
    sheetHost.remove()
  })
  await act(async () => {
    sheetRoot.render(
      <PhoneModelSheet
        mode="newRoom"
        host={sheetHost}
        navigator={fakeNav}
        kernel={"k1" as KernelId}
        selection={{ kernel: "k1" as KernelId, picks: {} }}
        change={() => {}}
        picked={() => {}}
        openNewRoom={() => {}}
        onClose={() => {}}
      />,
    )
  })
  assert.doesNotMatch(sheetHost.textContent ?? "", /No models available/)
  assert.match(sheetHost.textContent ?? "", /Could not load models\./)
  assert.equal(sheetHost.querySelector("[data-new-room-retry]")?.textContent, "Try again")
})

test("row 3194: background catalog retry (refreshing: true) keeps failed state and Try again steady without flapping", async t => {
  const failedRetryingLaunch: KernelLaunch = {
    target: null,
    defaults: null,
    catalog: null,
    projects: null,
    worktrees: null,
    refreshing: true,
    catalogProblem: "catalog timed out",
  }
  const k1Entry = { id: "k1" as KernelId, name: "studio", link: { state: "ready" as const, protocol: 1041 }, availability: { listed: true }, connectivity: { state: "connected" as const } }
  const fakeNav = {
    kernels: { get: () => ({ byId: { k1: k1Entry }, order: ["k1" as KernelId] }), subscribe: () => () => {} },
    launch: { get: () => ({ byKernel: { k1: failedRetryingLaunch } }), subscribe: () => () => {} },
    directoryPhase: { get: () => ({ state: "ready" as const }), subscribe: () => () => {} },
    warmLaunch: () => {},
    reconnectKernel: () => {},
  } as unknown as Parameters<typeof NewRoomPromptSettings>[0]["navigator"]

  // 1) Wide and phone prompt bars keep failed sentence + Try again during background retries
  for (const phone of [false, true]) {
    const host = document.createElement("div")
    host.className = "terminal-os"
    document.body.appendChild(host)
    const root = createRoot(host)
    await act(async () => {
      root.render(
        <NewRoomPromptSettings
          phone={phone}
          navigator={fakeNav}
          preferred={"k1" as KernelId}
          selection={{ kernel: "k1" as KernelId, picks: {} }}
          change={() => {}}
          picked={() => {}}
          openNewRoom={() => {}}
        />,
      )
    })
    assert.equal(host.querySelector('[data-launch-catalog-failed="true"]') !== null, true, `phone=${phone} stays failed while refreshing`)
    assert.match(host.querySelector("[data-new-room-retry]")?.textContent ?? "", /Try again/)
    assert.doesNotMatch(host.textContent ?? "", /Loading…/)
    await act(async () => root.unmount())
    host.remove()
  }

  // 2) New Room dialog stays in failed state while refreshing
  await mountNewRoom(t, failedRetryingLaunch)
  const retryRow = document.querySelector<HTMLElement>('.new-room-popup [data-new-room-status="cold-retry"]')
  assert.equal(retryRow !== null, true, "NewRoom stays failed while refreshing")
  assert.match(retryRow?.textContent ?? "", /Could not load providers and models\./)
  assert.doesNotMatch(document.querySelector(".new-room-popup")?.textContent ?? "", /Loading…/)

  // 3) ModelChooser and PhoneModelSheet stay failed while refreshing
  const host = document.createElement("div")
  host.className = "terminal-os shell"
  const anchor = document.createElement("button")
  host.appendChild(anchor)
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })
  let retries = 0
  await act(async () => {
    root.render(
      <>
        <ModelChooser
          anchor={anchor}
          launch={failedRetryingLaunch}
          selectedProvider=""
          selectedModel=""
          onClose={() => {}}
          onChoose={() => {}}
          onRetry={() => { retries += 1 }}
        />
        <PhoneModelSheet
          mode="newRoom"
          host={host}
          navigator={fakeNav}
          kernel={"k1" as KernelId}
          selection={{ kernel: "k1" as KernelId, picks: {} }}
          change={() => {}}
          picked={() => {}}
          openNewRoom={() => {}}
          onClose={() => {}}
        />
      </>,
    )
  })
  const chooserFailed = host.querySelector<HTMLElement>('.model-chooser-menu [data-launch-catalog-failed="true"]')
  assert.equal(chooserFailed !== null, true, "ModelChooser stays failed while refreshing")
  assert.match(chooserFailed?.textContent ?? "", /Could not load models\./)
  const chooserRetry = chooserFailed?.querySelector<HTMLButtonElement>("[data-new-room-retry]") ?? null
  assert.equal(chooserRetry?.textContent, "Try again")
  await act(async () => { chooserRetry!.click() })
  assert.equal(retries, 1)

  const sheetFailed = host.querySelector<HTMLElement>('.phone-model-sheet [data-launch-catalog-failed="true"]')
  assert.equal(sheetFailed !== null, true, "PhoneModelSheet stays failed while refreshing")
  assert.match(sheetFailed?.textContent ?? "", /Could not load models\./)
})

test("row 3194: ModelChooser and PhoneModelSheet settle after patience with Try again and Room AgentChoices wires onRetry", async t => {
  const previousPatience = loadingPatience.ms
  loadingPatience.ms = 25
  t.after(() => { loadingPatience.ms = previousPatience })

  const hangingLaunch: KernelLaunch = {
    target: null,
    defaults: null,
    catalog: null,
    projects: null,
    worktrees: null,
    refreshing: true,
    catalogProblem: null,
  }
  const k1Entry = { id: "k1" as KernelId, name: "studio", link: { state: "ready" as const, protocol: 1041 }, availability: { listed: true }, connectivity: { state: "connected" as const } }
  let reconnected = 0
  let forcedWarms = 0
  const fakeNav = {
    kernels: { get: () => ({ byId: { k1: k1Entry }, order: ["k1" as KernelId] }), subscribe: () => () => {} },
    launch: { get: () => ({ byKernel: { k1: hangingLaunch } }), subscribe: () => () => {} },
    directoryPhase: { get: () => ({ state: "ready" as const }), subscribe: () => () => {} },
    warmLaunch: (_k: KernelId, _s?: unknown, _w?: unknown, opts?: { readonly force?: boolean }) => { if (opts?.force) forcedWarms += 1 },
    reconnectKernel: () => { reconnected += 1 },
  } as unknown as Parameters<typeof NewRoomPromptSettings>[0]["navigator"]

  // 1) Hanging catalog on ModelChooser and PhoneModelSheet transitions to "Models not ready yet." + Try again after patience
  const host = document.createElement("div")
  host.className = "terminal-os shell"
  const anchor = document.createElement("button")
  host.appendChild(anchor)
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })
  let chooserRetries = 0
  await act(async () => {
    root.render(
      <>
        <ModelChooser
          anchor={anchor}
          launch={hangingLaunch}
          selectedProvider=""
          selectedModel=""
          onClose={() => {}}
          onChoose={() => {}}
          onRetry={() => { chooserRetries += 1 }}
        />
        <PhoneModelSheet
          mode="newRoom"
          host={host}
          navigator={fakeNav}
          kernel={"k1" as KernelId}
          selection={{ kernel: "k1" as KernelId, picks: {} }}
          change={() => {}}
          picked={() => {}}
          openNewRoom={() => {}}
          onClose={() => {}}
        />
      </>,
    )
  })
  assert.match(host.querySelector(".model-chooser-menu")?.textContent ?? "", /Loading models…/)
  assert.match(host.querySelector(".phone-model-sheet")?.textContent ?? "", /Loading models…/)
  assert.doesNotMatch(host.textContent ?? "", /No models available/)

  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })

  const chooserStalled = host.querySelector<HTMLElement>('.model-chooser-menu [data-launch-catalog-stalled="true"]')
  assert.equal(chooserStalled !== null, true, "ModelChooser leaves Loading models… after patience")
  assert.match(chooserStalled?.textContent ?? "", /Models not ready yet\./)
  const chooserRetryBtn = chooserStalled?.querySelector<HTMLButtonElement>("[data-new-room-retry]") ?? null
  assert.equal(chooserRetryBtn?.textContent, "Try again")

  const sheetStalled = host.querySelector<HTMLElement>('.phone-model-sheet [data-launch-catalog-stalled="true"]')
  assert.equal(sheetStalled !== null, true, "PhoneModelSheet leaves Loading models… after patience")
  assert.match(sheetStalled?.textContent ?? "", /Models not ready yet\./)
  const sheetRetryBtn = sheetStalled?.querySelector<HTMLButtonElement>("[data-new-room-retry]") ?? null
  assert.equal(sheetRetryBtn?.textContent, "Try again")

  await act(async () => {
    chooserRetryBtn!.click()
    sheetRetryBtn!.click()
  })
  assert.equal(chooserRetries, 1)
  assert.equal(reconnected, 1)
  assert.equal(forcedWarms, 1)
  assert.match(host.querySelector(".model-chooser-menu")?.textContent ?? "", /Loading models…/)
  assert.match(host.querySelector(".phone-model-sheet")?.textContent ?? "", /Loading models…/)

  // 2) Existing Room AgentChoices wires onRetry into ModelChooser
  const failedLaunch: KernelLaunch = { ...hangingLaunch, catalogProblem: "catalog timed out" }
  let roomReconnected = 0
  let roomForcedWarms = 0
  const agentRef: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }
  const agentConfig = {
    provider: "opencode",
    model: "big-pickle",
    effort: "",
    serviceTier: "",
    mode: "build" as const,
    permission: "yolo" as const,
    accountProfile: "default",
    worktree: "/w1",
    workspaceId: "/w1",
  }
  const emptyMap = new Map()
  const roomNav = {
    kernels: { get: () => ({ byId: { k1: k1Entry }, order: ["k1" as KernelId] }), subscribe: () => () => {} },
    launch: { get: () => ({ byKernel: { k1: failedLaunch } }), subscribe: () => () => {} },
    directoryPhase: { get: () => ({ state: "ready" as const }), subscribe: () => () => {} },
    prompts: {
      configurationSnapshot: () => agentConfig,
      configuration: async () => agentConfig,
      pendingSettings: { get: () => emptyMap, subscribe: () => () => {} },
      afterTurn: { get: () => emptyMap, subscribe: () => () => {} },
      withPendingSettings: (_a: AgentRef, cfg: typeof agentConfig) => cfg,
      configurationChanges: { get: () => null, subscribe: () => () => {} },
      appliesAfterTurn: () => false,
    },
    warmLaunch: (_k: KernelId, _s?: unknown, _w?: unknown, opts?: { readonly force?: boolean }) => { if (opts?.force) roomForcedWarms += 1 },
    reconnectKernel: () => { roomReconnected += 1 },
    rememberAgentConfiguration: () => {},
  } as unknown as Parameters<typeof useAgentSettings>[0]

  const roomHost = document.createElement("div")
  roomHost.className = "terminal-os shell"
  document.body.appendChild(roomHost)
  const roomRoot = createRoot(roomHost)
  t.after(async () => {
    await act(async () => roomRoot.unmount())
    roomHost.remove()
  })
  function RoomHarness() {
    const settings = useAgentSettings(roomNav, agentRef, true)
    return <>
      <button type="button" data-open-room-model onClick={event => settings.toggle("model", event.currentTarget, true)}>Model</button>
      <AgentChoices settings={settings} />
    </>
  }
  await act(async () => {
    roomRoot.render(<RoomHarness />)
    await new Promise(resolve => setTimeout(resolve, 10))
  })
  const openBtn = roomHost.querySelector<HTMLButtonElement>("[data-open-room-model]")!
  await act(async () => {
    openBtn.click()
    await new Promise(resolve => setTimeout(resolve, 20))
  })
  const roomRetry = roomHost.querySelector<HTMLButtonElement>('.model-chooser-menu [data-new-room-retry]')
  assert.equal(roomRetry !== null, true, "Room ModelChooser renders Try again via AgentChoices")
  assert.equal(roomRetry?.textContent, "Try again")
  await act(async () => { roomRetry!.click() })
  assert.equal(roomReconnected, 1)
  assert.equal(roomForcedWarms, 1)
})

test("row 3194: break during first load -> reconnect with defaults/projects ahead of catalog stays Loading… (never No model/No accounts), and stalled Try again restarts Loading…", async t => {
  const previousPatience = loadingPatience.ms
  loadingPatience.ms = 25
  t.after(() => { loadingPatience.ms = previousPatience })

  const previousRegistry = registeredProviders()
  setProviderRegistry(testRegistry)
  t.after(() => {
    if (previousRegistry.length > 0) setProviderRegistry(previousRegistry)
    else clearProviderRegistry()
  })

  const k1Entry = { id: "k1" as KernelId, name: "studio", link: { state: "ready" as const, protocol: 1041 }, availability: { listed: true }, connectivity: { state: "connected" as const } }
  const launchListeners = new Set<() => void>()
  let currentLaunch: KernelLaunch = {
    target: { workspace_id: "/w1", worktree_id: "/w1", directory: "/w1", repository_state: "ready" },
    defaults: { provider: null, model: null, effort: null },
    catalog: null,
    projects: [{ id: "p1", name: "Main", kind: "default", workspace_id: "/w1", status: "active" }],
    worktrees: { workspaceId: "/w1", list: [{ path: "/w1", branch: "main", label: null, current: true }], empty: false },
    refreshing: false,
    catalogProblem: "connection closed",
  }
  const emitLaunch = (next: KernelLaunch) => {
    currentLaunch = next
    for (const listener of launchListeners) listener()
  }
  let forcedWarms = 0
  const fakeNav = {
    kernels: { get: () => ({ byId: { k1: k1Entry }, order: ["k1" as KernelId] }), subscribe: () => () => {} },
    launch: {
      get: () => ({ byKernel: { k1: currentLaunch } }),
      subscribe: (listener: () => void) => { launchListeners.add(listener); return () => launchListeners.delete(listener) },
    },
    directoryPhase: { get: () => ({ state: "ready" as const }), subscribe: () => () => {} },
    warmLaunch: (_k: KernelId, _s?: unknown, _w?: unknown, opts?: { readonly force?: boolean }) => {
      if (opts?.force) {
        forcedWarms += 1
        emitLaunch({ ...currentLaunch, catalogProblem: null, refreshing: true })
      }
    },
    reconnectKernel: () => {},
  } as unknown as Parameters<typeof NewRoomPromptSettings>[0]["navigator"]

  for (const phone of [false, true]) {
    currentLaunch = {
      target: { workspace_id: "/w1", worktree_id: "/w1", directory: "/w1", repository_state: "ready" },
      defaults: { provider: null, model: null, effort: null },
      catalog: null,
      projects: [{ id: "p1", name: "Main", kind: "default", workspace_id: "/w1", status: "active" }],
      worktrees: { workspaceId: "/w1", list: [{ path: "/w1", branch: "main", label: null, current: true }], empty: false },
      refreshing: false,
      catalogProblem: "connection closed",
    }
    const host = document.createElement("div")
    host.className = "terminal-os shell"
    document.body.appendChild(host)
    const root = createRoot(host)
    await act(async () => {
      root.render(
        <NewRoomPromptSettings
          phone={phone}
          navigator={fakeNav}
          preferred={"k1" as KernelId}
          selection={{ kernel: "k1" as KernelId, picks: {} }}
          change={() => {}}
          picked={() => {}}
          openNewRoom={() => {}}
        />,
      )
    })
    assert.ok(host.querySelector('[data-launch-catalog-failed="true"]'), `failed state shows Try again (phone=${phone})`)

    // Reconnect clears catalogProblem while defaults/projects are already present and catalog is still in flight.
    await act(async () => {
      emitLaunch({ ...currentLaunch, catalogProblem: null, refreshing: true })
    })
    const reconnectedText = host.textContent ?? ""
    assert.match(reconnectedText, /Loading…/, `reconnect with catalog still missing returns to Loading… (phone=${phone})`)
    assert.doesNotMatch(reconnectedText, /No model|No accounts|No provider/, `never shows No model/No accounts while catalog is still in flight (phone=${phone})`)

    // Wait past patience so prompt bar settles to "Model", then open picker and press Try again -> restarts Loading…!
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
    assert.doesNotMatch(host.textContent ?? "", /Loading…|No model|No accounts/, `after patience expires, settles to calm field label (phone=${phone})`)

    if (!phone) {
      const modelBtn = host.querySelector<HTMLButtonElement>('[data-new-room-config-field="model"]')!
      await act(async () => {
        modelBtn.click()
        await new Promise(resolve => setTimeout(resolve, 60))
      })
      const retryBtn = host.querySelector<HTMLButtonElement>('.model-chooser-menu [data-new-room-retry]')
      assert.ok(retryBtn, "stalled ModelChooser offers Try again")
      await act(async () => { retryBtn!.click() })
      assert.match(host.textContent ?? "", /Loading…/, "pressing Try again after patience expired restarts Loading… in NewRoomPromptSettings")
    }

    // Finally catalog arrives -> real model appears.
    await act(async () => {
      emitLaunch({ ...makeLaunch(), catalogProblem: null, refreshing: false })
    })
    assert.match(host.textContent ?? "", /Haiku 5\.5/, `model fills in once catalog arrives (phone=${phone})`)
    assert.doesNotMatch(host.textContent ?? "", /No model|No accounts/)

    await act(async () => root.unmount())
    host.remove()
  }
  assert.ok(forcedWarms >= 1)
})

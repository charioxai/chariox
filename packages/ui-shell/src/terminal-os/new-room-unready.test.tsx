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
  type ClientStorage,
  type KernelId,
  type KernelLaunch,
  type NewRoomPicks,
  type ProviderRegistryEntry,
} from "@chariox/terminal-domain"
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
    assert.match(status?.textContent ?? "", /Could not load models\./)
    assert.doesNotMatch(host.textContent ?? "", /No model|No accounts|Loading…/)
    const retry = host.querySelector<HTMLButtonElement>("[data-new-room-retry]")
    assert.equal(retry !== null, true, `Try again renders (phone=${phone})`)
    assert.equal(retry?.textContent, "Try again")
    const beforeRe = reconnected
    const beforeWarm = forcedWarms
    await act(async () => { retry!.click() })
    assert.equal(reconnected, beforeRe + 1)
    assert.equal(forcedWarms, beforeWarm + 1)
    await act(async () => root.unmount())
    host.remove()
  }

  // 2) NewRoom popup shows failed sentence + Try again immediately (without waiting 8s patience)
  await mountNewRoom(t, failedLaunch)
  const retryRow = document.querySelector<HTMLElement>('.new-room-popup [data-new-room-status="cold-retry"]')
  assert.equal(retryRow !== null, true, "NewRoom popup shows failed status immediately on catalogProblem")
  assert.match(retryRow?.textContent ?? "", /Could not load providers and models\./)
  assert.equal(retryRow?.querySelector("[data-new-room-retry]")?.textContent, "Try again")
  assert.doesNotMatch(document.querySelector(".new-room-popup")?.textContent ?? "", /No model|No accounts|Loading…/)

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

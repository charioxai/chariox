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

async function mountNewRoom(
  t: test.TestContext,
  launch: KernelLaunch,
  initialPicks?: NewRoomPicks,
  options?: {
    readonly roomSlices?: () => Promise<readonly import("@chariox/terminal-domain").NewRoomSlice[]>
    readonly restored?: Parameters<typeof NewRoom>[0]["restored"]
    readonly begin?: Parameters<typeof NewRoom>[0]["begin"]
  },
) {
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
      roomSlices: options?.roomSlices ?? (async () => []),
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
          restored={options?.restored ?? null}
          begin={options?.begin ?? (() => {})}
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

test("row 2977: New Room does not offer slices on a machine without a slice service and says why in one sentence", async t => {
  const readyLaunch = makeLaunch({
    catalog: {
      ...makeLaunch().catalog!,
      accounts: [account("claude", "claude-1", "claude-1", true, "authenticated")],
    },
  })
  const sliceMissing = Object.assign(
    new Error("This machine cannot run slices: its Chariox release has no slice service. Create the slice on a machine that runs slices."),
    { code: "slice_service_missing" },
  )
  await mountNewRoom(t, readyLaunch, undefined, { roomSlices: async () => { throw sliceMissing } })
  const sliceRow = document.querySelector<HTMLElement>('.new-room-popup [data-row="slice"]')
  assert.ok(sliceRow, "Slice row renders")
  assert.match(sliceRow.textContent ?? "", /Unavailable/, "Slice row marks slices unavailable instead of Off")
  await act(async () => { sliceRow.click(); await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.equal(document.querySelector('[data-new-room-choices] [data-value="new-headless"]'), null, "must not offer New headless when machine has no slice service")
  assert.equal(document.querySelector('[data-new-room-choices] [data-value="new-headed"]'), null, "must not offer New headed when machine has no slice service")
  const note = document.querySelector<HTMLElement>(".new-room-popup [data-new-room-slice-unavailable]")
  assert.ok(note, "one-sentence reason explains why slices are unavailable")
  assert.match(note.textContent ?? "", /cannot run slices/i)
  const createBtn = document.querySelector<HTMLButtonElement>(".new-room-popup .create-room-button")!
  assert.equal(createBtn.disabled, false, "creating a Room without a slice still works on that machine")
})

test("row 2977: reopened New Room shows the Create Room failure reason instead of saying nothing", async t => {
  const readyLaunch = makeLaunch({
    catalog: {
      ...makeLaunch().catalog!,
      accounts: [account("claude", "claude-1", "claude-1", true, "authenticated")],
    },
  })
  const reason = "This machine cannot run slices: its Chariox release has no slice service. Create the slice on a machine that runs slices."
  await mountNewRoom(t, readyLaunch, undefined, {
    restored: {
      kernel: "k1" as KernelId,
      picks: { slice: "new-headless" },
      alias: "",
      agentName: "",
      problem: reason,
    },
  })
  const errorEl = document.querySelector<HTMLElement>(".new-room-popup [data-new-room-error]")
  assert.ok(errorEl, "Create Room failure reason renders when New Room reopens after a refusal")
  assert.equal(errorEl.getAttribute("role"), "alert")
  assert.equal(errorEl.textContent, reason)
})

test("row 2977: choosing New headless before a late slice_service_missing answer keeps the choice and blocks Create until the person picks Off", async t => {
  const readyLaunch = makeLaunch({
    catalog: {
      ...makeLaunch().catalog!,
      accounts: [account("claude", "claude-1", "claude-1", true, "authenticated")],
    },
  })
  let rejectSlices!: (error: unknown) => void
  const slicesDeferred = new Promise<readonly import("@chariox/terminal-domain").NewRoomSlice[]>((_resolve, reject) => {
    rejectSlices = reject
  })
  const begun: unknown[] = []
  await mountNewRoom(t, readyLaunch, undefined, {
    roomSlices: () => slicesDeferred,
    begin: (_kernel, options) => { begun.push(options) },
  })

  // Before the slice list answers, the person explicitly chooses "New headless".
  const sliceBtnBefore = document.querySelector<HTMLButtonElement>('.new-room-popup [data-row="slice"]')!
  await act(async () => { sliceBtnBefore.click(); await new Promise(resolve => setTimeout(resolve, 0)) })
  const newHeadless = document.querySelector<HTMLButtonElement>('[data-new-room-choices] [data-value="new-headless"]')
  assert.ok(newHeadless, "New headless is selectable while slices list is still pending")
  await act(async () => { newHeadless.click(); await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.match(document.querySelector<HTMLElement>('.new-room-popup [data-row="slice"]')?.textContent ?? "", /New headless/)

  // Late answer arrives: this machine has no slice service.
  const sliceMissing = Object.assign(
    new Error("This machine cannot run slices: its Chariox release has no slice service."),
    { code: "slice_service_missing" },
  )
  await act(async () => { rejectSlices(sliceMissing); await new Promise(resolve => setTimeout(resolve, 0)) })

  // The person's explicit choice stays, Create Room is blocked, and one plain sentence explains why.
  const sliceRowAfter = document.querySelector<HTMLButtonElement>('.new-room-popup [data-row="slice"]')!
  assert.equal(sliceRowAfter.tagName, "BUTTON", "Slice row must stay clickable so the person can pick Off")
  assert.match(sliceRowAfter.textContent ?? "", /New headless/, "late slice_service_missing must not switch the person's choice off")
  const createBtn = document.querySelector<HTMLButtonElement>(".new-room-popup .create-room-button")!
  assert.equal(createBtn.disabled, true, "Create Room must be disabled rather than starting a plain Room against the person's choice")
  const unready = document.querySelector<HTMLElement>('.new-room-popup [data-new-room-status="unready"]')
  assert.ok(unready, "one-sentence explanation renders while unavailable slice remains chosen")
  assert.match(unready.textContent ?? "", /cannot run slices/i)
  await act(async () => { createBtn.click(); await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.equal(begun.length, 0, "clicking disabled Create Room must not create a plain Room")

  // Picking Off explicitly unlocks plain Room creation.
  await act(async () => { sliceRowAfter.click(); await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.equal(document.querySelector('[data-new-room-choices] [data-value="new-headless"]'), null, "menu must not re-offer New headless")
  const offOption = document.querySelector<HTMLButtonElement>('[data-new-room-choices] [data-value="off"]')
  assert.ok(offOption, "menu offers Off so the person can clear their slice choice")
  await act(async () => { offOption.click(); await new Promise(resolve => setTimeout(resolve, 0)) })

  const createBtnAfterOff = document.querySelector<HTMLButtonElement>(".new-room-popup .create-room-button")!
  assert.equal(createBtnAfterOff.disabled, false, "picking Off unlocks Create Room for a plain Room")
  assert.equal(document.querySelector('.new-room-popup [data-new-room-status="unready"]'), null)
  await act(async () => { createBtnAfterOff.click(); await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.equal(begun.length, 1)
  assert.equal((begun[0] as { slice?: unknown }).slice, undefined)
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"

import { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors"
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
    restored?: Parameters<typeof NewRoom>[0]["restored"]
    requestKernel?: (kernelId: KernelId, request: unknown) => Promise<unknown>
    onBegin?: (kernel: KernelId, draft?: Parameters<Parameters<typeof NewRoom>[0]["begin"]>[3]) => void
    extraKernels?: Readonly<Record<string, { readonly name: string; readonly launch: KernelLaunch }>>
  },
) {
  const previousRegistry = registeredProviders()
  setProviderRegistry(testRegistry)
  t.after(() => {
    if (previousRegistry.length > 0) setProviderRegistry(previousRegistry)
    else clearProviderRegistry()
  })

  const k1Entry = { id: "k1" as KernelId, name: "studio", link: { state: "ready" as const, protocol: 1040 }, availability: { listed: true }, connectivity: { state: "connected" as const } }
  const extraEntries = Object.entries(options?.extraKernels ?? {}).map(([id, cfg]) => [
    id,
    { id: id as KernelId, name: cfg.name, link: { state: "ready" as const, protocol: 1040 }, availability: { listed: true }, connectivity: { state: "connected" as const } },
  ] as const)
  const kState = {
    byId: { k1: k1Entry, ...Object.fromEntries(extraEntries) },
    order: ["k1" as KernelId, ...extraEntries.map(([id]) => id as KernelId)],
  }
  const launchState = {
    byKernel: {
      k1: launch,
      ...Object.fromEntries(Object.entries(options?.extraKernels ?? {}).map(([id, cfg]) => [id, cfg.launch])),
    },
  }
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
    requestKernel: options?.requestKernel ?? (async () => ({})),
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
          begin={(kernel, _options, _projectName, draft) => { options?.onBegin?.(kernel, draft) }}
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

test("row 3136: New Room admission-lock retry shows one Repair button, sends RepairMachineSlices, and continues creating the room automatically", async t => {
  const readyLaunch = makeLaunch({
    catalog: {
      ...makeLaunch().catalog!,
      accounts: [account("claude", "claude-1", "claude-1", true, "authenticated")],
    },
  })
  const requests: Array<{ kernel: KernelId; request: unknown }> = []
  const begun: KernelId[] = []
  await mountNewRoom(t, readyLaunch, undefined, {
    restored: {
      kernel: "k1" as KernelId,
      picks: { project: "existing:p1", worktree: "existing:/w1", provider: "claude-p", model: "claude-haiku-5-5", slice: "new-headless" },
      alias: "my-room",
      agentName: "helper",
      sliceRepairNeeded: true,
    },
    requestKernel: async (kernel, request) => {
      requests.push({ kernel, request })
      return { MachineSlicesRepaired: { machine: "studio", status: "repaired", detail: "Slices are ready on this machine." } }
    },
    onBegin: kernel => { begun.push(kernel) },
  })

  const status = document.querySelector<HTMLElement>('.new-room-popup [data-new-room-status="slice-repair"]')
  assert.ok(status, "slice-repair status renders on restored admission-lock retry")
  assert.match(status.textContent ?? "", /Slices aren’t set up on studio yet\./)
  assert.doesNotMatch(status.textContent ?? "", /administrator|chariox-setup/i)
  const repairBtns = document.querySelectorAll<HTMLButtonElement>('.new-room-popup [data-slice-action="repair"]')
  assert.equal(repairBtns.length, 1, "exactly one Repair button")
  assert.equal(repairBtns[0]!.textContent, "Repair")

  await act(async () => {
    repairBtns[0]!.click()
    await new Promise(resolve => setTimeout(resolve, 0))
  })

  assert.equal(requests.length, 1)
  assert.equal(requests[0]!.kernel, "k1")
  assert.deepEqual(requests[0]!.request, { RepairMachineSlices: {} })
  assert.deepEqual(begun, ["k1"], "room creation continues automatically after repair succeeds")
})

test("row 3136: New Room Repair catches Error responses, clears Repairing state, and shows the inline refusal", async t => {
  const readyLaunch = makeLaunch({
    catalog: {
      ...makeLaunch().catalog!,
      accounts: [account("claude", "claude-1", "claude-1", true, "authenticated")],
    },
  })
  const begun: KernelId[] = []
  await mountNewRoom(t, readyLaunch, undefined, {
    restored: {
      kernel: "k1" as KernelId,
      picks: { project: "existing:p1", worktree: "existing:/w1", provider: "claude-p", model: "claude-haiku-5-5", slice: "new-headless" },
      alias: "my-room",
      agentName: "helper",
      sliceRepairNeeded: true,
    },
    requestKernel: async () => ({
      Error: { message: "The Vault is locked. Unlock the Vault to use its saved machine sign-in, then try again." },
    }),
    onBegin: kernel => { begun.push(kernel) },
  })

  const repairBtn = document.querySelector<HTMLButtonElement>('.new-room-popup [data-slice-action="repair"]')!
  await act(async () => {
    repairBtn.click()
    await new Promise(resolve => setTimeout(resolve, 0))
  })

  const status = document.querySelector<HTMLElement>('.new-room-popup [data-new-room-status="slice-repair"]')!
  assert.match(status.textContent ?? "", /The Vault is locked\./, "inline refusal must render on Error response")
  assert.equal(repairBtn.disabled, false, "Repair button must re-enable after Error response")
  assert.equal(repairBtn.textContent, "Repair", "Repair label must clear from Repairing…")
  assert.deepEqual(begun, [], "room creation must not continue on refusal")
})

test("row 3136: New Room Repair strips transport framing from real BrowserKernelRequestError refusals", async t => {
  const readyLaunch = makeLaunch({
    catalog: {
      ...makeLaunch().catalog!,
      accounts: [account("claude", "claude-1", "claude-1", true, "authenticated")],
    },
  })
  for (const sentence of ["Slices repair was cancelled.", "Slices repair could not be started."]) {
    await t.test(sentence, async st => {
      await mountNewRoom(st, readyLaunch, undefined, {
        restored: {
          kernel: "k1" as KernelId,
          picks: { project: "existing:p1", worktree: "existing:/w1", provider: "claude-p", model: "claude-haiku-5-5", slice: "new-headless" },
          alias: "my-room",
          agentName: "helper",
          sliceRepairNeeded: true,
        },
        requestKernel: async () => {
          throw new BrowserKernelRequestError({
            code: "local_transport_error",
            message: `local transport \`slice.repair\` failed: ${sentence}`,
            retryable: true,
          })
        },
      })

      const repairBtn = document.querySelector<HTMLButtonElement>('.new-room-popup [data-slice-action="repair"]')!
      await act(async () => {
        repairBtn.click()
        await new Promise(resolve => setTimeout(resolve, 0))
      })

      const text = document.querySelector<HTMLElement>('.new-room-popup [data-new-room-status="slice-repair"] > span')!.textContent
      assert.equal(text, sentence)
      assert.doesNotMatch(text ?? "", /local transport|code=|retryable=/i)
    })
  }
})

test("row 3136: changing machine, name, or folder while Repair is in flight clears the notice without auto-creating", async t => {
  const readyLaunch = makeLaunch({
    catalog: {
      ...makeLaunch().catalog!,
      accounts: [account("claude", "claude-1", "claude-1", true, "authenticated")],
    },
  })
  const restored = {
    kernel: "k1" as KernelId,
    picks: { project: "existing:p1", worktree: "existing:/w1", provider: "claude-p", model: "claude-haiku-5-5", slice: "new-headless" },
    alias: "my-room",
    agentName: "helper",
    sliceRepairNeeded: true,
  }

  for (const mutation of ["machine", "name", "folder"] as const) {
    await t.test(`changed ${mutation} while repair is held`, async st => {
      let resolveRepair: ((reply: unknown) => void) | null = null
      const begun: Array<{ kernel: KernelId; alias: string; directory?: string }> = []
      await mountNewRoom(st, readyLaunch, undefined, {
        restored,
        extraKernels: mutation === "machine" ? { k2: { name: "workstation", launch: readyLaunch } } : undefined,
        requestKernel: () => new Promise(resolve => { resolveRepair = resolve }),
        onBegin: (kernel, draft) => { begun.push({ kernel, alias: draft?.alias ?? "", directory: draft?.directory }) },
      })

      const repairBtn = document.querySelector<HTMLButtonElement>('.new-room-popup [data-slice-action="repair"]')!
      await act(async () => { repairBtn.click() })
      assert.ok(resolveRepair, "repair request must be in flight")

      if (mutation === "machine") {
        const machineRow = document.querySelector<HTMLButtonElement>('.new-room-popup [data-row="machine"]')!
        await act(async () => { machineRow.click() })
        const k2Choice = document.querySelector<HTMLButtonElement>('[data-new-room-choices] [data-value="k2"]')!
        await act(async () => { k2Choice.click() })
      } else if (mutation === "name") {
        const aliasRow = document.querySelector<HTMLElement>('.new-room-popup [data-row="alias"]')!
        await act(async () => { aliasRow.click() })
        const input = document.querySelector<HTMLInputElement>('.new-room-popup [data-row="alias"] input')!
        await act(async () => {
          const setter = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value")!.set!
          setter.call(input, "other-room")
          input.dispatchEvent(new window.Event("input", { bubbles: true }))
        })
        await act(async () => {
          input.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true }))
        })
      } else {
        const workspaceRow = document.querySelector<HTMLElement>('.new-room-popup [data-row="workspace"]')!
        await act(async () => { workspaceRow.click() })
        const input = document.querySelector<HTMLInputElement>('.new-room-popup [data-row="workspace"] input')!
        await act(async () => {
          const setter = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value")!.set!
          setter.call(input, "/w2")
          input.dispatchEvent(new window.Event("input", { bubbles: true }))
        })
        await act(async () => {
          input.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true }))
        })
      }

      await act(async () => {
        resolveRepair!({ MachineSlicesRepaired: { machine: "studio", status: "repaired", detail: "Slices are ready on this machine." } })
        await new Promise(resolve => setTimeout(resolve, 0))
      })

      assert.deepEqual(begun, [], `must not auto-create when ${mutation} changed during repair`)
      assert.equal(document.querySelector('.new-room-popup [data-new-room-status="slice-repair"]'), null, "repair notice must clear after repair succeeds")
    })
  }
})

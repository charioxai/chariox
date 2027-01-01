// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3063: prompt settings and New Room with no machine, list still coming, machine offline, and machine just added.
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act, useState, useSyncExternalStore } from "react"
import { createRoot } from "react-dom/client"
import { fireEvent } from "@testing-library/react"
import {
  clearProviderRegistry,
  createStore,
  registeredProviders,
  setProviderRegistry,
  type ClientStorage,
  type DirectoryPhase,
  type KernelId,
  type KernelLaunch,
  type KernelsState,
  type LaunchState,
  type Navigator,
  type ProviderRegistryEntry,
} from "@chariox/terminal-domain"
import { NewRoom } from "./new-room.js"
import { loadingPatience } from "./loading-patience.js"
import { NewRoomPromptSettings, type NewRoomPromptSelection } from "./new-room-prompt-settings.js"
import { SelectedMachineContext } from "./selected-machine.js"
import { listedRoomSelection } from "./new-room-selection.js"
import { mount } from "./shell-test-support.js"

const testRegistry: readonly ProviderRegistryEntry[] = [
  {
    id: "codex",
    display_name: "Codex",
    backends: [{ id: "codex", label: "Codex" }],
    hosts_third_party_models: false,
  },
]

const catalog = {
  connected: ["codex"],
  default: { codex: "gpt-fast" },
  all: [{
    id: "codex",
    name: "Codex",
    models: {
      "gpt-fast": { id: "gpt-fast", name: "GPT Fast", status: "active", variants: { low: {}, high: {} } },
    },
  }],
}

const account = {
  owner_user_id: "u",
  provider: "codex",
  profile_id: "codex-1",
  label: "codex-1",
  origin: "default" as const,
  is_default: true,
  auth_state: "authenticated" as const,
}

const fullLaunch: KernelLaunch = {
  target: { workspace_id: "/w1", worktree_id: "/w1", directory: "/w1", repository_state: "ready" },
  defaults: { provider: "codex", model: "gpt-fast", effort: "high" },
  catalog: { catalog, accounts: [account], revisions: null },
  projects: [{ id: "p1", name: "Main", kind: "default", workspace_id: "/w1", status: "active" }],
  worktrees: { workspaceId: "/w1", list: [{ path: "/w1", branch: "main", label: null, current: true }], empty: false },
}

function kernelItem(id: string, name: string, online: boolean) {
  return {
    id: id as KernelId,
    name,
    machineId: id,
    machineName: name,
    lastSeenAt: Date.now(),
    link: online ? { state: "ready" as const, protocol: 9999 } : null,
    connectivity: online ? { state: "connected" as const, protocol: 9999 } : { state: "offline" as const },
    machinePresence: online ? ("online" as const) : ("unknown" as const),
    availability: { machineUp: online, shown: online, listed: online },
  }
}

function createFakeNavigator(initial: {
  readonly directory: DirectoryPhase
  readonly kernels: KernelsState
  readonly launch?: LaunchState
}) {
  const directoryPhase = createStore<DirectoryPhase>(initial.directory)
  const kernels = createStore<KernelsState>(initial.kernels)
  const launch = createStore<LaunchState>(initial.launch ?? { byKernel: {} })
  const rooms = createStore({ byKernel: {} })
  const navigator = {
    directoryPhase,
    kernels,
    launch,
    rooms,
    warmLaunch: () => {},
    reconnectKernel: () => {},
    prompts: {
      canInviteByLink: false,
      roomName: async () => "room-1",
      roomSlices: async () => [],
      worktrees: async () => ({ list: [], empty: false }),
      collaborators: async () => [],
    },
  } as unknown as Navigator
  return { navigator, directoryPhase, kernels, launch }
}

const noopStorage: ClientStorage = {
  read: () => undefined,
  write: () => ({ saved: true }),
}

function registerTestProviders(t: test.TestContext) {
  const previous = registeredProviders()
  setProviderRegistry(testRegistry)
  t.after(() => {
    if (previous.length > 0) setProviderRegistry(previous)
    else clearProviderRegistry()
  })
}

async function renderSettings(
  t: test.TestContext,
  navigator: Navigator,
  options: { readonly phone?: boolean; readonly initialSelection?: NewRoomPromptSelection } = {},
) {
  registerTestProviders(t)
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })
  function Harness() {
    const kernels = useSyncExternalStore(navigator.kernels.subscribe, navigator.kernels.get)
    const soleMachine = kernels.order.length === 1 ? kernels.order[0] : null
    const [selection, setSelection] = useState<NewRoomPromptSelection>(options.initialSelection ?? { kernel: null, picks: {} })
    return (
      <NewRoomPromptSettings
        navigator={navigator}
        selection={listedRoomSelection(selection, kernels, soleMachine, null)}
        change={setSelection}
        picked={() => {}}
        openNewRoom={() => {}}
        phone={options.phone}
      />
    )
  }
  await act(async () => { root.render(<Harness />) })
  return host
}

test("row 3063 (condition 1): with no machine connected, desktop and expanded phone show zero Loading and zero dead chips", async t => {
  const { navigator } = createFakeNavigator({
    directory: { state: "ready" },
    kernels: { byId: {}, order: [] },
  })
  const desktop = await renderSettings(t, navigator)
  const desktopStrip = desktop.querySelector("[aria-label='New Room prompt configuration']")
  assert.ok(desktopStrip, "desktop prompt settings container stays mounted to preserve row height")
  assert.doesNotMatch(desktopStrip.textContent ?? "", /Loading/)
  assert.equal(desktopStrip.querySelectorAll("button").length, 0, "no dead Workspace/Worktree/Model/Account/Variant/Full buttons with zero machines")

  const phone = await renderSettings(t, navigator, { phone: true })
  const phoneStrip = phone.querySelector("[aria-label='New Room prompt configuration']")
  assert.ok(phoneStrip, "phone prompt settings container stays mounted")
  assert.doesNotMatch(phoneStrip.textContent ?? "", /Loading/)
  assert.equal(phoneStrip.querySelector("[data-phone-model-trigger]"), null, "no dead phone model trigger with zero machines")
})

test("row 3063 (condition 1): while machine list is still coming, desktop and phone stay quiet and keep their size", async t => {
  const { navigator } = createFakeNavigator({
    directory: { state: "loading" },
    kernels: { byId: {}, order: [] },
  })
  const desktop = await renderSettings(t, navigator)
  const desktopStrip = desktop.querySelector("[aria-label='New Room prompt configuration']")
  assert.ok(desktopStrip, "desktop container keeps its place while directory loads")
  assert.equal((desktopStrip.textContent ?? "").trim(), "", "no Loading… or No machine text while list is still coming")
  assert.equal(desktopStrip.querySelectorAll("button").length, 0)

  const phone = await renderSettings(t, navigator, { phone: true })
  const phoneStrip = phone.querySelector("[aria-label='New Room prompt configuration']")
  assert.ok(phoneStrip)
  assert.equal((phoneStrip.textContent ?? "").trim(), "")
  assert.equal(phoneStrip.querySelector("[data-phone-model-trigger]"), null)
})

test("row 3063 (condition 1): an offline machine is not no-machine and keeps its known values without Loading", async t => {
  const kOff = kernelItem("k-off", "Studio", false)
  const { navigator } = createFakeNavigator({
    directory: { state: "ready" },
    kernels: { byId: { "k-off": kOff } as never, order: ["k-off" as KernelId] },
    launch: { byKernel: { "k-off": fullLaunch } },
  })
  const desktop = await renderSettings(t, navigator)
  const strip = desktop.querySelector("[aria-label='New Room prompt configuration']")!
  assert.doesNotMatch(strip.textContent ?? "", /Loading/)
  assert.match(strip.textContent ?? "", /w1/)
  assert.match(strip.textContent ?? "", /main/)
  assert.match(strip.textContent ?? "", /GPT Fast/)
  assert.match(strip.textContent ?? "", /codex-1/)
  assert.match(strip.textContent ?? "", /high/i)
  assert.match(strip.textContent ?? "", /Full/)

  const phone = await renderSettings(t, navigator, { phone: true })
  const trigger = phone.querySelector("[data-phone-model-trigger]")
  assert.ok(trigger, "expanded phone keeps known model trigger when machine is offline")
  assert.doesNotMatch(trigger.textContent ?? "", /Loading/)
  assert.match(trigger.textContent ?? "", /GPT Fast/)

  // An offline machine never heard from before shows neither Loading… nor five dead field names.
  const unheard = createFakeNavigator({
    directory: { state: "ready" },
    kernels: { byId: { "k-off": kOff } as never, order: ["k-off" as KernelId] },
    launch: { byKernel: {} },
  })
  const unheardDesktop = await renderSettings(t, unheard.navigator)
  const unheardStrip = unheardDesktop.querySelector("[aria-label='New Room prompt configuration']")!
  assert.doesNotMatch(unheardStrip.textContent ?? "", /Loading/)
  assert.equal(unheardStrip.querySelectorAll("button").length, 0)
})

test("row 3063 (condition 2): when a machine is added, all places appear together in one step, not one by one", async t => {
  const { navigator, kernels, launch } = createFakeNavigator({
    directory: { state: "ready" },
    kernels: { byId: {}, order: [] },
  })
  const desktop = await renderSettings(t, navigator)
  const fieldsShown = () => [...desktop.querySelectorAll<HTMLElement>("[data-new-room-config-field]")].map(el => el.dataset.newRoomConfigField)
  const loadingCount = () => ((desktop.textContent ?? "").match(/Loading…/g) ?? []).length

  assert.deepEqual(fieldsShown(), [], "starts empty with no machine")
  assert.equal(loadingCount(), 0)

  // Machine connects; launch parts arrive in separate updates.
  const k1 = kernelItem("k1", "Studio", true)
  await act(async () => {
    kernels.update(() => ({ byId: { k1 } as never, order: ["k1" as KernelId] }))
  })
  assert.deepEqual(fieldsShown(), [], "places stay held together while all launch parts are pending")
  assert.ok(loadingCount() <= 1, `at most one calm Loading… while connected kernel answers (got ${loadingCount()})`)

  // Step 1: only target + projects arrive.
  await act(async () => {
    launch.update(() => ({
      byKernel: {
        k1: { target: fullLaunch.target, projects: fullLaunch.projects, catalog: null, defaults: null, worktrees: null },
      },
    }))
  })
  assert.deepEqual(fieldsShown(), [], "workspace must not pop in before worktree/model/account/variant arrive")

  // Step 2: worktrees arrive, catalog + defaults still pending.
  await act(async () => {
    launch.update(state => ({
      byKernel: {
        ...state.byKernel,
        k1: { ...state.byKernel.k1!, worktrees: fullLaunch.worktrees },
      },
    }))
  })
  assert.deepEqual(fieldsShown(), [], "workspace and worktree must not pop in before model/account/variant arrive")

  // Step 3: catalog + defaults arrive -> all 6 places appear together in ONE step.
  await act(async () => {
    launch.update(() => ({ byKernel: { k1: fullLaunch } }))
  })
  assert.deepEqual(fieldsShown(), ["workspace", "worktree", "model", "account", "variant", "access"])
  assert.equal(loadingCount(), 0)
})

test("row 3063 (condition 3): New Room popup with no machine shows only the way to add a machine, no dead — rows", async t => {
  registerTestProviders(t)
  const { navigator } = createFakeNavigator({
    directory: { state: "ready" },
    kernels: { byId: {}, order: [] },
  })
  let openedMachines = 0
  let closed = 0
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => {
    root.render(
      <SelectedMachineContext.Provider value={{ kernel: null, select: () => {} }}>
        <NewRoom
          navigator={navigator}
          storage={noopStorage}
          principal="person-1"
          preferred={null}
          restored={null}
          begin={() => {}}
          close={() => { closed += 1 }}
          openAccounts={() => {}}
          openMachines={() => { openedMachines += 1 }}
        />
      </SelectedMachineContext.Provider>,
    )
  })

  const popup = document.querySelector(".new-room-popup")
  assert.ok(popup, "New Room popup mounts")
  assert.doesNotMatch(popup.textContent ?? "", /Loading…/, "no Loading… rows with zero machines")
  assert.doesNotMatch(popup.textContent ?? "", /—/, "no dead — rows with zero machines")
  assert.equal(popup.querySelector(".create-room-button"), null, "no dead disabled Create Room button with zero machines")
  for (const dead of ["project", "provider", "account", "model", "variant", "workspace", "worktree"]) {
    assert.equal(popup.querySelector(`[data-row='${dead}']`), null, `dead row ${dead} must not show with zero machines`)
  }
  const addButton = popup.querySelector<HTMLButtonElement>("[data-action='add-this-machine']")
  assert.ok(addButton, "existing Add this machine action is offered")
  assert.match(addButton.textContent ?? "", /Add this machine/)
  await act(async () => { fireEvent.click(addButton) })
  assert.equal(closed, 1, "clicking Add this machine closes New Room")
  assert.equal(openedMachines, 1, "clicking Add this machine opens Settings > Machines")
})

test("row 3063 (condition 4): typing a prompt and sending without a machine keeps the typed text and opens the way to add a machine", async t => {
  const shell = await mount(t, { entries: [], kernels: [] })
  const input = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.ok(input, "prompt input exists")
  await act(async () => {
    input.value = "Check the release logs"
    fireEvent.input(input)
  })
  const send = shell.doc.querySelector<HTMLButtonElement>("[data-action='send-prompt']")!
  assert.equal(send.disabled, false, "send button is clickable once text is typed")
  await act(async () => { fireEvent.click(send) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })

  assert.equal(input.value, "Check the release logs", "typed text must stay in the prompt box")
  assert.equal(shell.doc.querySelector("[role='alert']"), null, "no technical error banner on send without a machine")
  const popup = shell.doc.querySelector(".new-room-popup")
  assert.ok(popup, "same way to a machine opens on Send")
  assert.doesNotMatch(popup.textContent ?? "", /Loading…|—/)
  const addButton = popup.querySelector<HTMLButtonElement>("[data-action='add-this-machine']")
  assert.ok(addButton, "Add this machine button is shown")
  await act(async () => { fireEvent.click(addButton) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.ok(shell.doc.querySelector("[data-settings-window]"), "Settings > Machines opens")
  assert.equal(input.value, "Check the release logs", "typed text stays after opening Settings > Machines")
})

test("row 3063 (condition 3, Cloud): New Room popup with no machine and managed-machine offer shows only Machine and Add this machine", async t => {
  registerTestProviders(t)
  const { navigator } = createFakeNavigator({
    directory: { state: "ready" },
    kernels: { byId: {}, order: [] },
  })
  let openedSheet = 0
  let openedMachines = 0
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => {
    root.render(
      <SelectedMachineContext.Provider value={{ kernel: null, select: () => {} }}>
        <NewRoom
          navigator={navigator}
          storage={noopStorage}
          principal="person-1"
          preferred={null}
          restored={null}
          setupActions={{
            openSheet: () => { openedSheet += 1 },
            pendingMachine: null,
            busy: false,
            refusal: null,
          }}
          begin={() => {}}
          close={() => {}}
          openAccounts={() => {}}
          openMachines={() => { openedMachines += 1 }}
        />
      </SelectedMachineContext.Provider>,
    )
  })

  const popup = document.querySelector(".new-room-popup")!
  assert.doesNotMatch(popup.textContent ?? "", /Loading…|—/)
  assert.equal(popup.querySelector(".create-room-button"), null)
  const machineRow = popup.querySelector<HTMLButtonElement>("[data-row='machine']")
  assert.ok(machineRow && !machineRow.disabled, "Machine row is offered for New managed machine…")
  const addButton = popup.querySelector<HTMLButtonElement>("[data-action='add-this-machine']")
  assert.ok(addButton, "Add this machine button is also offered")
  await act(async () => { fireEvent.click(machineRow) })
  const managedOption = document.querySelector<HTMLButtonElement>("[role='menuitemradio'][data-value='new-managed-machine']")
  assert.ok(managedOption, "New managed machine… menu option opens")
  await act(async () => { fireEvent.click(managedOption) })
  assert.equal(openedSheet, 1)
  await act(async () => { fireEvent.click(addButton) })
  assert.equal(openedMachines, 1)
})

test("row 3063 (patience regression): connected silent kernel shows at most one calm Loading… then settles to neutral without aria-busy", async t => {
  const realPatience = loadingPatience.ms
  loadingPatience.ms = 25
  t.after(() => { loadingPatience.ms = realPatience })
  const k1 = kernelItem("k1", "Studio", true)
  const { navigator, launch } = createFakeNavigator({
    directory: { state: "ready" },
    kernels: { byId: { k1 } as never, order: ["k1" as KernelId] },
  })
  const desktop = await renderSettings(t, navigator)
  const strip = () => desktop.querySelector("[aria-label='New Room prompt configuration']")!
  assert.equal(((strip().textContent ?? "").match(/Loading…/g) ?? []).length, 1, "at most one calm Loading… while connected kernel answers")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.doesNotMatch(strip().textContent ?? "", /Loading/, "after patience expires no Loading… remains")
  assert.equal(strip().querySelectorAll("[aria-busy='true']").length, 0, "no prompt setting claims to be busy after patience")
  await act(async () => { launch.update(() => ({ byKernel: { k1: fullLaunch } })) })
  assert.match(strip().textContent ?? "", /GPT Fast/, "late kernel answer fills in automatically")
})

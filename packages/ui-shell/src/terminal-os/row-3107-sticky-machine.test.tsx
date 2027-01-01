// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3107: sticky chosen machine across reload, new tab, newly added machines, momentary unreachability,
// and removal; open Vault, Files and Settings windows stay with the machine they were opened for;
// Create Vault never sends to another machine; Desk-1 unsent draft survives reload with machine & recipient.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  assistantKey,
  readPromptDraft,
  readSelectedMachine,
  resolveSelectedMachine,
  saveSelectedMachine,
  type KernelEntry,
  type KernelId,
  type KernelRequest,
  type OutlineKernel,
  type ProviderAccountPort,
  type ProviderAccountsRegistry,
  holdUnsentPrompt,
  releaseUnsentPrompt,
} from "@chariox/terminal-domain"
import { KernelVaultModel } from "@chariox/terminal-domain/provider-accounts"
import { VaultEntriesModel } from "@chariox/terminal-domain/vault"

import { initialShellState } from "@chariox/terminal-os-model"
import { openDockApp } from "./dock-apps.js"
import { appears } from "./appears-test-support.js"
import { preparePageReloadEvent } from "./page-update.js"
import { focusKey } from "./prompt-focus.js"
import { FilesWindow } from "./programs/files/files-window.js"
import { VaultWindow } from "./programs/vault-window.js"
import { defaultMachineSettleTimeoutMs, SelectedMachineContext, useSelectedMachine, useSelectedMachineState, type SelectedMachine } from "./selected-machine.js"
import { chooseSelectedMachine, FakeKernel, memoryStorage, mount, tabOf } from "./shell-test-support.js"

const id = (name: string) => name as KernelId
const connected = { state: "ready", protocol: 1051 } as const
const settle = (ms = 40) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })

const outlineKernel = (
  kernelId: string,
  name: string,
  state: "connected" | "connecting" | "reconnecting" | "offline" | "unreachable" = "connected",
  shown = state === "connected" || state === "connecting" || state === "reconnecting",
): OutlineKernel => ({
  id: id(kernelId),
  name,
  machineName: name,
  lastSeenAt: state === "connected" ? Date.now() : Date.now() - 60_000,
  connectivity: { state } as OutlineKernel["connectivity"],
  connectivityLabel: state,
  machinePresence: state === "connected" ? "online" : state === "offline" ? "unlisted" : "unknown",
  availability: { machineUp: shown, shown, listed: shown },
  roomList: { state: "ready" } as OutlineKernel["roomList"],
  unreadAgentCount: 0,
  projects: [],
})

function setViewportWidth(width: number) {
  Object.defineProperty(globalThis.window, "innerWidth", { value: width, configurable: true, writable: true })
  Object.defineProperty(globalThis.window, "innerHeight", { value: width <= 700 ? 844 : 900, configurable: true, writable: true })
  globalThis.window.dispatchEvent(new globalThis.window.Event("resize"))
}

test("3107 (unit): saved machine stays through offline/connecting/reconnecting/unlisted and only yields when full directory confirms removal", () => {
  const mA = outlineKernel("box-a", "box-node-0123456789abcdef-2", "offline", false)
  const mB = outlineKernel("chariox-b", "chariox-managed-primary", "connected", true)
  // Offline remembered machine is KEPT, never switched to connected machine B.
  assert.equal(resolveSelectedMachine(null, [mA, mB], null, id("box-a"), true)?.id, "box-a")
  // Connecting remembered machine with shown=false is KEPT.
  const mAConnecting = outlineKernel("box-a", "box-node-0123456789abcdef-2", "connecting", false)
  assert.equal(resolveSelectedMachine(null, [mAConnecting, mB], null, id("box-a"), true)?.id, "box-a")
  // Remembered machine NOT YET in partial list while directoryReady=false returns null (waits; does NOT pick B!).
  assert.equal(resolveSelectedMachine(null, [mB], null, id("box-a"), false), null)
  // Once full directoryReady=true confirms box-a is removed from the account, falls back to B.
  assert.equal(resolveSelectedMachine(null, [mB], null, id("box-a"), true)?.id, "chariox-b")
})

test("3107 (decisions 1-4): shown machine saved at once, kept across reload & new tab, second open tab keeps its own machine", async t => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
  const storage = memoryStorage()
  const host1 = document.createElement("div")
  const host2 = document.createElement("div")
  document.body.append(host1, host2)
  const root1 = createRoot(host1)
  const root2 = createRoot(host2)
  t.after(async () => {
    await act(async () => { root1.unmount(); root2.unmount() })
    host1.remove()
    host2.remove()
  })

  const seen1: { current: SelectedMachine | null } = { current: null }
  const seen2: { current: SelectedMachine | null } = { current: null }
  function Tab({ outline, ready = true, seen }: { readonly outline: readonly OutlineKernel[]; readonly ready?: boolean; readonly seen: { current: SelectedMachine | null } }) {
    const selected = useSelectedMachineState(storage, "ada", outline, null, false, ready)
    return <SelectedMachineContext.Provider value={selected}><Probe seen={seen} /></SelectedMachineContext.Provider>
  }
  function Probe({ seen }: { readonly seen: { current: SelectedMachine | null } }) {
    seen.current = useSelectedMachine()
    return <span>{seen.current.kernel?.name ?? "none"}</span>
  }

  const chariox = outlineKernel("chariox-1", "chariox-managed-primary", "connected", true)
  const box = outlineKernel("box-1", "box-node-0123456789abcdef-2", "connected", true)

  // First opening with no click: shown machine is saved AT ONCE.
  await act(async () => { root1.render(<Tab outline={[chariox]} seen={seen1} />) })
  assert.equal(seen1.current?.kernel?.id, "chariox-1")
  assert.equal(readSelectedMachine(storage, "ada"), "chariox-1", "first shown machine must be saved at once without requiring a click")

  // Reload with a newly added alphabetically-earlier machine (`box-node-...` < `chariox-managed-...`): stays on chariox-1!
  await act(async () => { root2.render(<Tab outline={[box, chariox]} seen={seen2} />) })
  assert.equal(seen2.current?.kernel?.id, "chariox-1", "new tab/reload must keep chariox-1 even when box-node sorts earlier")

  // Tab 2 explicitly switches to box-1; Tab 1 stays open on chariox-1!
  await act(async () => { seen2.current!.select(id("box-1")) })
  assert.equal(seen2.current?.kernel?.id, "box-1")
  await act(async () => { root1.render(<Tab outline={[box, chariox]} seen={seen1} />) })
  assert.equal(seen1.current?.kernel?.id, "chariox-1", "already-open Tab 1 keeps its own machine while open")

  // Reload while saved box-1 is NOT YET in directory (directoryReady=false) and chariox-1 IS connected: waits for box-1!
  await act(async () => { root2.unmount() })
  const root3 = createRoot(host2)
  t.after(async () => { await act(async () => { root3.unmount() }) })
  const seen3: { current: SelectedMachine | null } = { current: null }
  await act(async () => { root3.render(<Tab outline={[chariox]} ready={false} seen={seen3} />) })
  assert.equal(seen3.current?.kernel?.id, "box-1", "new tab waits for saved box-1 while directory is loading instead of taking chariox-1")
  assert.equal(seen3.current?.kernel?.name, "box-node-0123456789abcdef-2", "waiting chip shows saved machine name")
})

for (const width of [1440, 390] as const) {
  test(`3107 (${width}px): Create Vault stays on machine A across new machine joining, reload, away/return, and removal — never sends to machine B`, async t => {
    setViewportWidth(width)
    const storage = memoryStorage()
    const kA = new FakeKernel(id("box-a"))
    const kB = new FakeKernel(id("chariox-b"))
    const createdOn: string[] = []

    const wireVault = (kernel: FakeKernel, initialAwaiting: boolean) => {
      let awaiting = initialAwaiting
      let unlocked = !initialAwaiting
      const origSend = kernel.send.bind(kernel)
      kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
        if ("GetCredentialVaultStatus" in request) {
          return {
            CredentialVaultStatus: {
              status: { unlocked, awaiting_passphrase: awaiting },
              unlock: { durations: [{ kind: "once" }, { kind: "minutes", minutes: 60 }], default: { kind: "minutes", minutes: 60 } },
            },
          } as T
        }
        if ("CreateCredentialVault" in request) {
          createdOn.push(kernel.kernelId)
          awaiting = false
          unlocked = true
          return { CredentialVaultCreated: { status: { unlocked: true, awaiting_passphrase: false } } } as T
        }
        if ("ListCredentials" in request) {
          return { CredentialsListed: { credentials: [] } } as T
        }
        return origSend<T>(request)
      }
    }
    wireVault(kA, true)
    wireVault(kB, true)

    let entries: KernelEntry[] = [
      { kernelId: id("box-a"), displayName: "box-node-0123456789abcdef-2", machineId: "box-a", issuer: "cloud", presence: "online" },
    ]
    let notifyDirectory: (() => void) | null = null
    const directory = {
      list: async () => entries,
      onChanged: (cb: () => void) => { notifyDirectory = cb; return () => { notifyDirectory = null } },
    }

    const shell1 = await mount(t, { storage, kernels: [kA, kB], directory, entries })
    await act(async () => { kA.setStatus(connected) })
    await settle(60)

    // (a) First opening: box-a is shown and saved at once.
    const chip1 = await appears(() => shell1.doc.querySelector<HTMLElement>("[data-machine-chip]"), "top-bar machine chip")
    assert.equal(chip1.getAttribute("data-machine-chip"), "box-a")
    assert.equal(readSelectedMachine(storage, "person-1"), "box-a", "first opening saves chosen machine at once")

    // Open Vault on machine A -> Create Vault popup names box-a.
    await shell1.click("[data-dock-item='vault'], [data-desktop-builtin='vault']")
    await settle(80)
    const popup1 = await appears(() => shell1.doc.querySelector<HTMLElement>("[data-vault-unlock]"), "Create Vault popup opens for box-a")
    assert.match(popup1.textContent ?? "", /box-node-0123456789abcdef-2/)

    // (b) A NEW machine (chariox-b) joins the account EXACTLY while Create Vault is open!
    entries = [
      { kernelId: id("chariox-b"), displayName: "a-brand-new-chariox-managed", machineId: "chariox-b", issuer: "cloud", presence: "online" },
      { kernelId: id("box-a"), displayName: "box-node-0123456789abcdef-2", machineId: "box-a", issuer: "cloud", presence: "online" },
    ]
    await act(async () => { notifyDirectory?.(); kB.setStatus(connected) })
    await settle(60)
    assert.equal(shell1.doc.querySelector("[data-machine-chip]")?.getAttribute("data-machine-chip"), "box-a", "top bar must stay on box-a when a new machine joins")
    assert.match(shell1.doc.querySelector("[data-vault-unlock]")?.textContent ?? "", /box-node-0123456789abcdef-2/, "Create Vault popup still names box-a")
    await shell1.dispose()

    // (c) Reload while box-a is temporarily OFFLINE and chariox-b is ONLINE!
    entries = [
      { kernelId: id("chariox-b"), displayName: "a-brand-new-chariox-managed", machineId: "chariox-b", issuer: "cloud", presence: "online" },
      { kernelId: id("box-a"), displayName: "box-node-0123456789abcdef-2", machineId: "box-a", issuer: "cloud", presence: "offline", lastSeenAt: Date.now() - 5_000 },
    ]
    const kA2 = new FakeKernel(id("box-a"))
    const kB2 = new FakeKernel(id("chariox-b"))
    wireVault(kA2, true)
    wireVault(kB2, true)
    const shell2 = await mount(t, { storage, kernels: [kA2, kB2], directory, entries })
    await act(async () => { kB2.setStatus(connected) })
    await settle(80)

    assert.equal(shell2.doc.querySelector("[data-machine-chip]")?.getAttribute("data-machine-chip"), "box-a", "reload keeps offline box-a at the top instead of switching to chariox-b")
    const vaultLoadingAway = shell2.doc.querySelector("[data-vault-window]")
    assert.ok(vaultLoadingAway?.matches("[data-loading-mark]") || vaultLoadingAway?.querySelector("[data-loading-mark]"), "open Vault keeps its quiet loading look while box-a is away (no waiting sentence)")
    assert.equal(shell2.doc.querySelectorAll("[data-vault-unlock]").length, 0, "no Create Vault popup while box-a is away")
    assert.equal(createdOn.length, 0, "no Vault created while box-a is away")

    // box-a comes back online -> Create Vault submits ONLY to box-a (NEVER chariox-b!).
    entries = [
      { kernelId: id("chariox-b"), displayName: "a-brand-new-chariox-managed", machineId: "chariox-b", issuer: "cloud", presence: "online" },
      { kernelId: id("box-a"), displayName: "box-node-0123456789abcdef-2", machineId: "box-a", issuer: "cloud", presence: "online" },
    ]
    await act(async () => { notifyDirectory?.(); kA2.setStatus(connected) })
    await settle(100)
    const unlockBtn = shell2.doc.querySelector<HTMLButtonElement>(".vault-unlock-button")
    if (unlockBtn && !shell2.doc.querySelector("[data-vault-unlock]")) await act(async () => { unlockBtn.click() })
    const popup2 = await appears(() => shell2.doc.querySelector<HTMLElement>("[data-vault-unlock]"), "Create Vault popup returns for box-a")
    assert.match(popup2.textContent ?? "", /box-node-0123456789abcdef-2/)
    const inputs = [...popup2.querySelectorAll<HTMLInputElement>("input[type='password']")]
    assert.ok(inputs.length >= 2, "Create Vault form has passphrase + repeat inputs")
    const setter = Object.getOwnPropertyDescriptor(globalThis.window.HTMLInputElement.prototype, "value")!.set!
    await act(async () => {
      for (const inp of inputs) {
        setter.call(inp, "correct-horse-battery-staple")
        inp.dispatchEvent(new globalThis.window.Event("input", { bubbles: true }))
      }
    })
    const submitBtn = popup2.querySelector<HTMLButtonElement>("button[type='submit']")!
    await act(async () => { submitBtn.click() })
    await settle(80)
    assert.deepEqual(createdOn, ["box-a"], "Create Vault must send ONLY to box-a, never to chariox-b")

    // (d) box-a is truly REMOVED from the account -> now (and only now) top bar falls back to chariox-b.
    entries = [
      { kernelId: id("chariox-b"), displayName: "a-brand-new-chariox-managed", machineId: "chariox-b", issuer: "cloud", presence: "online" },
    ]
    await act(async () => { notifyDirectory?.() })
    await settle(60)
    assert.equal(shell2.doc.querySelector("[data-machine-chip]")?.getAttribute("data-machine-chip"), "chariox-b", "removing box-a from the account finally switches to remaining machine chariox-b")
  })
}

test("3107 (decision 5): Files window stays with its opened machine and never falls back to first machine or overwrites saved place", async t => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })

  const savedPlaces: unknown[] = []
  const other = outlineKernel("chariox-b", "chariox-managed-primary", "connected", true)
  const fakeFiles = {} as never

  // Target machine box-a is away (not in kernels list) even with directoryReady=true: Files MUST NOT fall back to chariox-b!
  await act(async () => {
    root.render(
      <FilesWindow
        files={fakeFiles}
        kernel={null}
        initial={id("box-a")}
        kernels={[other]}
        directoryReady={true}
        place={{ saved: { kernel: "box-a", folder: "/work", view: "columns", mode: "list", treeRoot: "/work", expanded: [], active: null, tabs: [] } as never, save: p => savedPlaces.push(p) }}
      />,
    )
  })
  const text = host.textContent ?? ""
  assert.doesNotMatch(text, /chariox-managed-primary/, "Files must never switch to machine B")
  assert.equal(savedPlaces.length, 0, "Files must never overwrite saved place with another machine")
  // While directory is still loading, Files shows quiet LoadingMark (no sentence, no fallback to B).
  await act(async () => {
    root.render(
      <FilesWindow
        files={fakeFiles}
        kernel={null}
        initial={id("box-a")}
        kernels={[other]}
        directoryReady={false}
        place={{ saved: { kernel: "box-a", folder: "/work", view: "columns", mode: "list", treeRoot: "/work", expanded: [], active: null, tabs: [] } as never, save: p => savedPlaces.push(p) }}
      />,
    )
  })
  assert.ok(host.querySelector("[data-loading-mark]"), "Files keeps quiet loading look while waiting for its machine")
  assert.equal(savedPlaces.length, 0, "Files still never overwrites saved place")
})

test("3107 (decision 5): open Settings window stays with the machine it was opened for when top bar switches", async t => {
  setViewportWidth(1440)
  const storage = memoryStorage()
  const kA = new FakeKernel(id("box-a"))
  const kB = new FakeKernel(id("chariox-b"))
  const entries: KernelEntry[] = [
    { kernelId: id("box-a"), displayName: "box-node-0123456789abcdef-2", machineId: "box-a", issuer: "cloud", presence: "online" },
    { kernelId: id("chariox-b"), displayName: "chariox-managed-primary", machineId: "chariox-b", issuer: "cloud", presence: "online" },
  ]
  saveSelectedMachine(storage, "person-1", id("box-a"))
  const shell = await mount(t, { storage, kernels: [kA, kB], entries })
  await act(async () => { kA.setStatus(connected); kB.setStatus(connected) })
  await settle(60)

  await shell.click("[data-dock-item='settings'], [data-desktop-builtin='settings']")
  await settle(80)
  await shell.click("[data-settings-section='accounts']")
  await settle(60)
  assert.equal(shell.doc.querySelector("[data-settings-accounts]")?.getAttribute("data-selected-machine"), "box-a")

  // Switch top-bar chip to chariox-b: already-open Settings window stays on box-a!
  await shell.click("[data-machine-chip]")
  await settle(40)
  await shell.click("[data-new-room-choices] [data-value='chariox-b']")
  await settle(60)
  assert.equal(shell.doc.querySelector("[data-machine-chip]")?.getAttribute("data-machine-chip"), "chariox-b")
  assert.equal(shell.doc.querySelector("[data-settings-accounts]")?.getAttribute("data-selected-machine"), "box-a", "open Settings window stays with the machine it was opened for")
})

test("3107 (decision 5): a machine that needs an update, picked while Settings is open, shows its Software Update in that window", async t => {
  setViewportWidth(1440)
  const storage = memoryStorage()
  const current = new FakeKernel(id("box-a"))
  const old = new FakeKernel(id("old-b"))
  current.remoteMachines = {
    machines: [
      { machine_id: "old-b", display_name: "Attic", presence: "online" as const, kernels: [{ kernel_id: "old-b", local_protocol: 1022 }] },
      { machine_id: "box-a", display_name: "Studio", presence: "online" as const },
    ],
    offline_machines: [],
  }
  const entries: KernelEntry[] = [
    { kernelId: id("box-a"), displayName: "Studio", machineId: "box-a", issuer: "cloud", presence: "online" },
    { kernelId: id("old-b"), displayName: "Attic", machineId: "old-b", issuer: "cloud", presence: "online" },
  ]
  saveSelectedMachine(storage, "person-1", id("box-a"))
  const shell = await mount(t, { storage, kernels: [current, old], entries })
  await act(async () => { current.setStatus(connected) })
  await settle(60)
  await shell.click("[data-dock-item='settings'], [data-desktop-builtin='settings']")
  await settle(80)
  await shell.click("[data-settings-section='accounts']")
  await settle(60)

  // It is offered here only so that it can be updated, so the pick leads there.
  await shell.click("[data-machine-chip]")
  await settle(40)
  await shell.click("[data-new-room-choices] [data-value='old-b']")
  const card = await appears(() => shell.doc.querySelector("[data-outdated-machine-update]"), "the update of the picked machine")
  assert.match(card.textContent ?? "", /protocol 1022/)
  assert.equal(shell.doc.querySelectorAll("[data-settings-window]").length, 1, "in the Settings window that was open")
  assert.equal(shell.doc.querySelector("[data-machine-chip]")?.getAttribute("data-machine-chip"), "old-b")
})

for (const width of [1440, 390] as const) {
  test(`3107 (decision 6, ${width}px): unsent Desk-1 draft survives reload with its machine and recipient even when a new machine joins`, async t => {
    setViewportWidth(width)
    const storage = memoryStorage()
    const kA = new FakeKernel(id("chariox-a"))
    const kB = new FakeKernel(id("box-new"))
    const draftText = `row 3107 unsent desk draft at ${width}px`
    kA.assistants = [{
      assistant_id: "asst-1",
      name: "Assistant",
      provider: "codex",
      is_default: true,
      default_since_ms: 1000,
      thread: { session_id: "sess-asst-1", agent_id: "agent-asst-1" },
      created_at_ms: 1000,
    }]

    const entriesBefore: KernelEntry[] = [
      { kernelId: id("chariox-a"), displayName: "chariox-managed-primary", machineId: "chariox-a", issuer: "cloud", presence: "online" },
    ]
    const shell1 = await mount(t, { storage, kernels: [kA], entries: entriesBefore })
    await act(async () => { kA.setStatus(connected) })
    await settle(60)

    const textarea1 = await appears(() => shell1.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]"), "prompt textarea")
    const setter = Object.getOwnPropertyDescriptor(globalThis.window.HTMLTextAreaElement.prototype, "value")!.set!
    await act(async () => {
      textarea1.focus()
      setter.call(textarea1, draftText)
      textarea1.dispatchEvent(new globalThis.window.Event("input", { bubbles: true }))
    })
    // Simulate auto-reload prepare event immediately (even before 180ms debounce timer!).
    await act(async () => {
      shell1.doc.defaultView!.dispatchEvent(new shell1.doc.defaultView!.CustomEvent(preparePageReloadEvent, { detail: { build: "v0.1.4-next", waitUntil() {} } }))
    })
    await shell1.dispose()

    // Reload with a newly added alphabetically-earlier machine `box-new` AND before assistants arrive!
    const entriesAfter: KernelEntry[] = [
      { kernelId: id("box-new"), displayName: "box-node-0001", machineId: "box-new", issuer: "cloud", presence: "online" },
      { kernelId: id("chariox-a"), displayName: "chariox-managed-primary", machineId: "chariox-a", issuer: "cloud", presence: "online" },
    ]
    const kA2 = new FakeKernel(id("chariox-a"))
    const kB2 = new FakeKernel(id("box-new"))
    kA2.assistants = kA.assistants
    const shell2 = await mount(t, { storage, kernels: [kB2, kA2], entries: entriesAfter })
    // The machine of the draft is slow: its assistant comes late.
    await act(async () => { kB2.setStatus(connected) })
    await settle(60)
    assert.equal(shell2.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")?.value, draftText, "unsent Desk-1 draft text is there before its machine has answered")
    await act(async () => { kA2.setStatus(connected) })
    await settle(60)

    assert.equal(shell2.doc.querySelector("[data-machine-chip]")?.getAttribute("data-machine-chip"), "chariox-a", "reload keeps chariox-a despite newly added box-node-0001")
    const textarea2 = await appears(() => shell2.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]"), "prompt textarea after reload")
    assert.equal(textarea2.value, draftText, "unsent Desk-1 draft text must reappear immediately after reload")
    assert.ok(readPromptDraft(storage, "person-1", '["chariox-a","sess-asst-1","agent-asst-1"]').text === draftText || textarea2.value === draftText)
  })
}

test("3107 (removed-machine placeholder): VaultWindow and FilesWindow say the machine was removed instead of 'No machines online' and never fall back to another machine", async t => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })

  const calls: string[] = []
  const portFor = (kId: string): ProviderAccountPort => ({
    kernelRef: kId,
    currentKernelRef: () => kId,
    protocolVersion: 1051,
    send: async req => {
      calls.push(`${kId}:${Object.keys(req as object)[0]}`)
      return {
        CredentialVaultStatus: {
          status: { unlocked: false, awaiting_passphrase: true },
          unlock: { durations: [{ kind: "once" }], default: { kind: "once" } },
        },
      }
    },
  })
  const mA = new KernelVaultModel(id("box-a"), portFor("box-a"))
  const mB = new KernelVaultModel(id("chariox-b"), portFor("chariox-b"))
  const eA = new VaultEntriesModel(portFor("box-a"))
  const eB = new VaultEntriesModel(portFor("chariox-b"))
  const vaults = {
    vaultForKernel: (k: KernelId) => (k === "box-a" ? mA : mB),
    entriesForKernel: (k: KernelId) => (k === "box-a" ? eA : eB),
  } as unknown as ProviderAccountsRegistry
  const kB = outlineKernel("chariox-b", "chariox-managed-primary", "connected", true)
  const savedPlaces: unknown[] = []

  await act(async () => {
    root.render(
      <div>
        <VaultWindow vaults={vaults} kernel={null} targetKernelId={id("box-a")} kernels={[kB]} directoryReady={true} deskActive={true} />
        <FilesWindow files={{} as never} kernel={undefined} initial={id("box-a")} kernels={[kB]} directoryReady={true} place={{ saved: null, save: p => savedPlaces.push(p) }} />
      </div>,
    )
  })
  const placeholders = host.querySelectorAll(".placeholder-view")
  assert.equal(placeholders.length, 2, "both VaultWindow and FilesWindow render a placeholder")
  assert.match(host.querySelector("[data-vault-window]")?.textContent ?? "", /This machine was removed/, "Vault must not say 'No machines online' while chariox-b is online")
  assert.match(placeholders[1]?.textContent ?? "", /This machine was removed/, "Files must not fall back to chariox-b or say 'No machines online'")
  assert.equal(savedPlaces.length, 0, "Files must not overwrite saved place with another machine")
  assert.equal(calls.filter(c => c.startsWith("chariox-b:")).length, 0, "never talks to chariox-b")
})

for (const width of [1440, 390] as const) {
  test(`3107 (11 openings with fresh storage, ${width}px): 11 fresh openings with alternating connect order never stamp box-node early and always settle on studio-mac (11/11)`, async t => {
    setViewportWidth(width)
    const entries: KernelEntry[] = [
      { kernelId: id("box-node"), displayName: "box-node-0123456789abcdef-2", machineId: "box-node", issuer: "cloud", presence: "online" },
      { kernelId: id("studio-mac"), displayName: "studio-mac", machineId: "studio-mac", issuer: "cloud", presence: "online" },
    ]
    const assistantView = {
      assistant_id: "asst-default",
      name: "Assistant",
      provider: "codex",
      is_default: true,
      default_since_ms: 1000,
      thread: { session_id: "sess-1", agent_id: "agent-1" },
      created_at_ms: 1000,
    }
    const seen: string[] = []
    for (let i = 0; i < 11; i++) {
      // Fresh storage on EVERY opening (not carried from iteration 0!).
      const storage = memoryStorage()
      const kBox = new FakeKernel(id("box-node"))
      const kRound = new FakeKernel(id("studio-mac"))
      kRound.assistants = [assistantView]
      const shell = await mount(t, { storage, kernels: [kBox, kRound], entries })
      if (i % 2 === 0) {
        await act(async () => { kBox.setStatus(connected) })
        await settle(25)
        // Before kRound connects, box-node must NOT be stamped on the chip or saved to storage!
        assert.notEqual(shell.doc.querySelector("[data-machine-chip]")?.getAttribute("data-machine-chip"), "box-node", `open ${i}: must not stamp box-node while studio-mac is still connecting`)
        assert.equal(readSelectedMachine(storage, "person-1"), null, `open ${i}: must not save box-node while studio-mac is still connecting`)
        await act(async () => { kRound.setStatus(connected) })
      } else {
        await act(async () => { kRound.setStatus(connected) })
        await settle(25)
        await act(async () => { kBox.setStatus(connected) })
      }
      await settle(40)
      const chip = await appears(() => shell.doc.querySelector<HTMLElement>("[data-machine-chip]"), `chip on open ${i}`)
      seen.push(chip.getAttribute("data-machine-chip") ?? "")
      assert.equal(readSelectedMachine(storage, "person-1"), "studio-mac", `open ${i}: must save studio-mac once settled`)
      await shell.dispose()
    }
    assert.deepEqual(seen, Array(11).fill("studio-mac"), "all 11 fresh openings must select studio-mac, zero flips")
  })
}

for (const width of [1440, 390] as const) {
  test(`3107 (finding 1, ${width}px): sending on Desk and opening + New Room while saved machine is offline never silently targets another online machine`, async t => {
    setViewportWidth(width)
    const storage = memoryStorage()
    saveSelectedMachine(storage, "person-1", id("box-a"), "box-node-0123456789abcdef-2")
    const entries: KernelEntry[] = [
      { kernelId: id("box-a"), displayName: "box-node-0123456789abcdef-2", machineId: "box-a", issuer: "cloud", presence: "offline" },
      { kernelId: id("chariox-b"), displayName: "chariox-managed-primary", machineId: "chariox-b", issuer: "cloud", presence: "online" },
    ]
    const kA = new FakeKernel(id("box-a"))
    const kB = new FakeKernel(id("chariox-b"))
    const bWrites: string[] = []
    const origBSend = kB.send.bind(kB)
    kB.send = async <T,>(request: KernelRequest): Promise<T> => {
      const op = Object.keys(request as object)[0] ?? ""
      if (op === "CreateSession" || op === "SubmitPrompt" || op === "Assistants") bWrites.push(op)
      return origBSend<T>(request)
    }
    const shell = await mount(t, { storage, kernels: [kA, kB], entries })
    await act(async () => {
      kA.setStatus({ state: "unreachable", reason: "offline" })
      kB.setStatus(connected)
    })
    await settle(60)

    const chip = await appears(() => shell.doc.querySelector<HTMLElement>("[data-machine-chip]"), "saved offline chip stays shown")
    assert.equal(chip.getAttribute("data-machine-chip"), "box-a", "top bar keeps offline box-a")

    // Type a prompt on the Desk and press Enter / Send: must NEVER send or create anything on chariox-b, and draft text stays!
    const textarea = await appears(() => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]"), "prompt textarea")
    const setter = Object.getOwnPropertyDescriptor(globalThis.window.HTMLTextAreaElement.prototype, "value")!.set!
    await act(async () => {
      textarea.focus()
      setter.call(textarea, "Do not leak to chariox-b")
      textarea.dispatchEvent(new globalThis.window.Event("input", { bubbles: true }))
    })
    await settle(30)
    // Click Send on the Desk prompt while saved box-a is offline and chariox-b is online:
    // must NEVER send CreateSession/SubmitPrompt/Assistants to chariox-b, draft text stays,
    // and any New Room dialog that opens targets box-a (not chariox-b)!
    const sendBtn = await appears(() => shell.doc.querySelector<HTMLButtonElement>("[data-action='send-prompt']"), "send button")
    assert.equal(sendBtn.disabled, false, "send button is enabled with draft text")
    await act(async () => { sendBtn.click() })
    await settle(100)
    assert.deepEqual(bWrites, [], "sending while saved box-a is offline must NEVER send CreateSession/SubmitPrompt/Assistants to chariox-b")
    assert.equal(textarea.value, "Do not leak to chariox-b", "unsent text stays intact")
    // Existing offline send notice (same promptFailureText wording used in an offline Room / workflow node) is shown in the shell toast:
    await settle(150)
    const notice = [...shell.doc.querySelectorAll<HTMLElement>("[role='status'], .ds-toast, .toast")]
      .find(el => /cannot be reached, so this prompt was not sent/.test(el.textContent ?? ""))
    assert.ok(notice, "existing offline send notice shown after pressing Send on Desk while chosen machine is offline")
    assert.match(notice.textContent ?? "", /box-node-0123456789abcdef-2 cannot be reached, so this prompt was not sent\. Your draft is still in the Prompt bar\. It can be sent when the machine is back\./)
    assert.equal(shell.doc.querySelector("[role='dialog']"), null, "pressing Send while offline shows the offline notice without popping open New Room")
  })
}

test("3107 (finding 2): when a saved machine was removed for good, fallback waits for default assistant instead of latching box-node", async t => {
  setViewportWidth(1440)
  const storage = memoryStorage()
  saveSelectedMachine(storage, "person-1", id("deleted-box"), "deleted-box")
  const entries: KernelEntry[] = [
    { kernelId: id("box-node"), displayName: "box-node-0123456789abcdef-2", machineId: "box-node", issuer: "cloud", presence: "online" },
    { kernelId: id("studio-mac"), displayName: "studio-mac", machineId: "studio-mac", issuer: "cloud", presence: "online" },
  ]
  const kBox = new FakeKernel(id("box-node"))
  const kRound = new FakeKernel(id("studio-mac"))
  for (const kernel of [kBox, kRound]) {
    const origSend = kernel.send.bind(kernel)
    kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
      if ("GetCredentialVaultStatus" in request) {
        return { CredentialVaultStatus: { status: { unlocked: false, awaiting_passphrase: true }, unlock: { durations: [{ kind: "once" }], default: { kind: "once" } } } } as T
      }
      return origSend<T>(request)
    }
  }
  kRound.assistants = [{
    assistant_id: "asst-default",
    name: "Assistant",
    provider: "codex",
    is_default: true,
    default_since_ms: 1000,
    thread: { session_id: "sess-1", agent_id: "agent-1" },
    created_at_ms: 1000,
  }]
  const shell = await mount(t, { storage, kernels: [kBox, kRound], entries })
  await act(async () => { kBox.setStatus(connected) })
  await settle(30)
  assert.notEqual(readSelectedMachine(storage, "person-1"), "box-node", "must not overwrite removed saved machine with box-node before studio-mac connects")
  await act(async () => { kRound.setStatus(connected) })
  await settle(60)
  const chip = await appears(() => shell.doc.querySelector<HTMLElement>("[data-machine-chip]"), "settled chip")
  assert.equal(chip.getAttribute("data-machine-chip"), "studio-mac")
  assert.equal(readSelectedMachine(storage, "person-1"), "studio-mac")
})

test("3107 (finding 4): Settings stays a single window on Dock click and follows the shown machine once its opened machine is removed for good", async t => {
  setViewportWidth(1440)
  const storage = memoryStorage()
  saveSelectedMachine(storage, "person-1", id("box-a"), "box-node-0123456789abcdef-2")
  let entries: KernelEntry[] = [
    { kernelId: id("box-a"), displayName: "box-node-0123456789abcdef-2", machineId: "box-a", issuer: "cloud", presence: "online" },
    { kernelId: id("chariox-b"), displayName: "chariox-managed-primary", machineId: "chariox-b", issuer: "cloud", presence: "online" },
  ]
  let notifyDirectory: (() => void) | null = null
  const directory = {
    list: async () => entries,
    onChanged: (cb: () => void) => { notifyDirectory = cb; return () => { notifyDirectory = null } },
  }
  const kA = new FakeKernel(id("box-a"))
  const kB = new FakeKernel(id("chariox-b"))
  const shell = await mount(t, { storage, kernels: [kA, kB], directory, entries })
  await act(async () => { kA.setStatus(connected); kB.setStatus(connected) })
  await settle(60)

  // Open Settings on box-a
  const settingsBtn = await appears(() => shell.doc.querySelector<HTMLButtonElement>("[data-dock-item='settings'], [data-desktop-builtin='settings']"), "Settings launcher")
  await act(async () => { settingsBtn.click() })
  await appears(() => shell.doc.querySelector<HTMLElement>("[data-settings-window]"), "Settings window opens")
  assert.equal(shell.doc.querySelectorAll("[data-settings-window]").length, 1, "one Settings window open")

  // Switch top bar to chariox-b and click Settings in the Dock again -> must NOT open a second Settings window!
  const chip = await appears(() => shell.doc.querySelector<HTMLElement>("[data-machine-chip]"), "machine chip")
  await act(async () => { chip.click() })
  const bOpt = await appears(() => [...shell.doc.querySelectorAll<HTMLElement>("[role='menu'] button, [role='menuitem'], [role='menuitemradio']")].find(el => /chariox-managed-primary/.test(el.textContent ?? "")), "chariox-b menu item")
  await act(async () => { bOpt.click() })
  await settle(40)
  await act(async () => { settingsBtn.click() })
  await settle(40)
  assert.equal(shell.doc.querySelectorAll("[data-settings-window]").length, 1, "clicking Settings in Dock never opens a second Settings window")

  const opened = shell.doc.querySelector<HTMLElement>("[data-settings-window]")!
  // Remove box-a for good -> the open Settings window must follow chariox-b (not stay stuck on kernel=null)!
  entries = [
    { kernelId: id("chariox-b"), displayName: "chariox-managed-primary", machineId: "chariox-b", issuer: "cloud", presence: "online" },
  ]
  await act(async () => { notifyDirectory?.() })
  await settle(80)
  assert.equal(shell.doc.querySelectorAll("[data-settings-window]").length, 1)
  const settingsEl = shell.doc.querySelector<HTMLElement>("[data-settings-window]")!
  assert.ok(settingsEl === opened, "the open window is not built anew when its machine goes")
  assert.ok(!settingsEl.querySelector("[data-loading-mark]"), "Settings follows chariox-b once box-a is removed for good instead of staying stuck loading")
})

test("3107 (timeout fallback without saving): nothing saved and default assistant's machine never connects -> usable fallback after timeout without saving it as the person's own", async t => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const storage = memoryStorage()
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })

  const seen: { current: SelectedMachine | null } = { current: null }
  function Probe({ outline, defaultAssistantKernel = null, assistantsSettled }: { readonly outline: readonly OutlineKernel[]; readonly defaultAssistantKernel?: KernelId | null; readonly assistantsSettled: boolean }) {
    seen.current = useSelectedMachineState(storage, "person-1", outline, null, false, true, defaultAssistantKernel, assistantsSettled)
    return null
  }
  const kBox = outlineKernel("box-node", "box-node-0123456789abcdef-2", "connected", true)
  const kRoundConnecting = outlineKernel("studio-mac", "studio-mac", "connecting", true)

  const readKernel = () => seen.current?.kernel ?? null
  await act(async () => { root.render(<Probe outline={[kBox, kRoundConnecting]} assistantsSettled={false} />) })
  assert.equal(readKernel(), null, "does not stamp box-node before default settles")
  assert.equal(readSelectedMachine(storage, "person-1"), null, "does not save box-node while waiting")

  await act(async () => { t.mock.timers.tick(defaultMachineSettleTimeoutMs + 50) })
  assert.equal(readKernel()?.id, "box-node", "after 3 s timeout, shows first reachable machine by name so the page is usable")
  assert.equal(readSelectedMachine(storage, "person-1"), null, "timeout fallback is NOT saved as the person's own choice")

  // Default assistant's machine connects at 5 s: page MUST stay on box-node for the life of this page and still not save it!
  const kRoundReady = outlineKernel("studio-mac", "studio-mac", "connected", true)
  await act(async () => {
    t.mock.timers.tick(2_000)
    root.render(<Probe outline={[kBox, kRoundReady]} defaultAssistantKernel={id("studio-mac")} assistantsSettled={true} />)
  })
  assert.equal(readKernel()?.id, "box-node", "once fallback is shown, late default at 5 s must not jump the open page")
  assert.equal(readSelectedMachine(storage, "person-1"), null, "fallback still is NOT saved as the person's own, so next opening can take default")
})

test("3107 (late default at 5 s keeps open page steady): chip, + New Room, Settings, and open Vault stay on fallback after 3 s timeout, and same when saved machine was removed", async t => {
  setViewportWidth(1440)
  // Part A: nothing saved, box-node connected, studio-mac (default assistant) connects at 5 s after 3 s timeout showed box-node.
  const storage = memoryStorage()
  const entries: KernelEntry[] = [
    { kernelId: id("box-node"), displayName: "box-node-0123456789abcdef-2", machineId: "box-node", issuer: "cloud", presence: "online" },
    { kernelId: id("studio-mac"), displayName: "studio-mac", machineId: "studio-mac", issuer: "cloud", presence: "online" },
  ]
  const kBox = new FakeKernel(id("box-node"))
  const kRound = new FakeKernel(id("studio-mac"))
  for (const kernel of [kBox, kRound]) {
    const origSend = kernel.send.bind(kernel)
    kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
      if ("GetCredentialVaultStatus" in request) {
        return { CredentialVaultStatus: { status: { unlocked: false, awaiting_passphrase: true }, unlock: { durations: [{ kind: "once" }], default: { kind: "once" } } } } as T
      }
      return origSend<T>(request)
    }
  }
  kRound.assistants = [{
    assistant_id: "asst-default",
    name: "Assistant",
    provider: "codex",
    is_default: true,
    default_since_ms: 1000,
    thread: { session_id: "sess-1", agent_id: "agent-1" },
    created_at_ms: 1000,
  }]
  const shell = await mount(t, { storage, kernels: [kBox, kRound], entries })
  await act(async () => { kBox.setStatus(connected) })
  await settle(40)
  assert.equal(readSelectedMachine(storage, "person-1"), null, "not saved while waiting")

  // Wait past the 3 s settle timeout so fallback box-node is shown:
  await settle(defaultMachineSettleTimeoutMs + 150)
  const chip = await appears(() => shell.doc.querySelector<HTMLElement>("[data-machine-chip]"), "fallback chip appears after 3 s timeout")
  assert.equal(chip.getAttribute("data-machine-chip"), "box-node", "shows fallback box-node after 3 s timeout")
  assert.equal(readSelectedMachine(storage, "person-1"), null, "timeout fallback is not saved to storage")

  // Open Vault and Settings while on fallback box-node:
  const vaultBtn = await appears(() => shell.doc.querySelector<HTMLButtonElement>("[data-desktop-builtin='vault']"), "Vault icon")
  await act(async () => { vaultBtn.click() })
  const vaultUnlock = await appears(() => shell.doc.querySelector<HTMLElement>("[data-vault-unlock]"), "Vault window opens")
  assert.match(vaultUnlock.textContent ?? "", /box-node-0123456789abcdef-2/, "Vault opened for fallback box-node")
  const settingsBtn = await appears(() => shell.doc.querySelector<HTMLButtonElement>("[data-dock-item='settings'], [data-desktop-builtin='settings']"), "Settings launcher")
  await act(async () => { settingsBtn.click() })
  await appears(() => shell.doc.querySelector<HTMLElement>("[data-settings-window]"), "Settings window opens")

  // Default assistant's machine studio-mac connects late (simulated 5 s):
  await act(async () => { kRound.setStatus(connected) })
  await settle(100)

  // Chip, open Vault, Settings, and + New Room ALL stay on box-node for the life of this page!
  assert.equal(shell.doc.querySelector<HTMLElement>("[data-machine-chip]")?.getAttribute("data-machine-chip"), "box-node", "chip stays on fallback box-node when default connects late")
  assert.match(shell.doc.querySelector<HTMLElement>("[data-vault-unlock]")?.textContent ?? "", /box-node-0123456789abcdef-2/, "open Vault stays on fallback box-node")
  assert.equal(shell.doc.querySelectorAll("[data-settings-window]").length, 1, "Settings stays open on fallback")
  assert.equal(readSelectedMachine(storage, "person-1"), null, "fallback still not saved as the person's own")

  await shell.click("[data-dock-start]")
  await shell.click(".agents-new-room")
  const machineRow = await appears(() => shell.doc.querySelector<HTMLElement>("[data-new-room] [data-row='machine']"), "New Room machine")
  assert.match(machineRow.textContent ?? "", /box-node-0123456789abcdef-2/, "New Room stays on fallback box-node")

  // Next opening (fresh tab / reload with the same storage) takes studio-mac now that studio-mac connects:
  const shell2 = await mount(t, { storage, kernels: [kBox, kRound], entries })
  await settle(80)
  const chip2 = await appears(() => shell2.doc.querySelector<HTMLElement>("[data-machine-chip]"), "next opening chip")
  assert.equal(chip2.getAttribute("data-machine-chip"), "studio-mac", "next opening picks studio-mac because fallback was not saved")

  // Part B: saved machine removed for good, fallback shown after 3 s, default connects at 5 s -> stays on fallback without saving box-node!
  const storageRemoved = memoryStorage()
  saveSelectedMachine(storageRemoved, "person-1", id("deleted-box"), "deleted-box")
  const kBox2 = new FakeKernel(id("box-node"))
  const kRound2 = new FakeKernel(id("studio-mac"))
  kRound2.assistants = kRound.assistants
  const shellRemoved = await mount(t, { storage: storageRemoved, kernels: [kBox2, kRound2], entries })
  await act(async () => { kBox2.setStatus(connected) })
  await settle(defaultMachineSettleTimeoutMs + 150)
  const chipRemoved = await appears(() => shellRemoved.doc.querySelector<HTMLElement>("[data-machine-chip]"), "removed-saved fallback chip after 3 s")
  assert.equal(chipRemoved.getAttribute("data-machine-chip"), "box-node")
  assert.equal(readSelectedMachine(storageRemoved, "person-1"), "deleted-box", "fallback did not overwrite storage")
  await act(async () => { kRound2.setStatus(connected) })
  await settle(100)
  assert.equal(shellRemoved.doc.querySelector<HTMLElement>("[data-machine-chip]")?.getAttribute("data-machine-chip"), "box-node", "removed-saved fallback stays on box-node when default connects late")
  assert.equal(readSelectedMachine(storageRemoved, "person-1"), "deleted-box", "removed-saved fallback still not persisted as box-node")
})

test("3107 discovery: a single cached machine does not settle a loading directory", async t => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
  const storage = memoryStorage()
  const root = createRoot(document.createElement("div"))
  t.after(async () => { await act(async () => root.unmount()) })
  function Probe() {
    const { kernel } = useSelectedMachineState(storage, "person-1", [outlineKernel("first", "First")], null, false, false, null, false)
    assert.equal(kernel, null)
    return null
  }
  await act(async () => root.render(<Probe />))
})

test("3107 discovery: machine apps wait, other apps open, and a confirmed empty account still explains the problem", () => {
  const state = initialShellState()
  const pending = { kernel: null, waiting: true } as const
  for (const app of ["files", "vault", "terminal", "browser"] as const) {
    assert.equal(openDockApp(state, app, pending).kind, "waiting")
    assert.equal(openDockApp(state, app, { kernel: null }).kind, "problem")
    assert.equal(openDockApp(state, app, { kernel: outlineKernel("round", "Round") }).kind, "changed")
  }
  assert.equal(openDockApp(state, "settings", pending).kind, "changed")
  assert.equal(openDockApp(state, "room", pending).kind, "overview")
})

async function duringDiscovery(t: Parameters<typeof mount>[0], saved = false) {
  setViewportWidth(1440)
  const storage = memoryStorage()
  const first = new FakeKernel(id("box-node"))
  const late = new FakeKernel(id("studio-mac"))
  late.startedPromptId = "orchard-1"
  if (saved) saveSelectedMachine(storage, "person-1", late.kernelId, "studio-mac")
  late.assistants = [{
    assistant_id: "asst-default", name: "Assistant", provider: "codex", is_default: true,
    default_since_ms: 1000, thread: { session_id: "room-1", agent_id: "agent-1" }, created_at_ms: 1000,
  }]
  const original = late.send.bind(late)
  late.send = async <T,>(request: KernelRequest): Promise<T> => {
    // A connected link can still be waiting for its first assistant list.
    if (saved && "GetRoomListSnapshot" in request) await new Promise(resolve => setTimeout(resolve, 100))
    if ("GetCredentialVaultStatus" in request) {
      return { CredentialVaultStatus: { status: { unlocked: false, awaiting_passphrase: true }, unlock: { durations: [{ kind: "once" }], default: { kind: "once" } } } } as T
    }
    return original<T>(request)
  }
  const shell = await mount(t, { storage, kernels: [first, late], entries: ["box-node", "studio-mac"].map(name => ({
    kernelId: id(name), displayName: name, machineId: name, issuer: "cloud", presence: "online",
  })) })
  const { doc } = shell
  await act(async () => first.setStatus(connected))
  await settle(60)
  const writes = (kernel: FakeKernel) => kernel.requests.filter(r => "CreateSession" in r || "SubmitPrompt" in r
    || ("Assistants" in r && ["create", "ensure_default"].includes((r.Assistants as { action: string }).action)))
  const checkWaiting = () => {
    assert.deepEqual(writes(first), [])
    assert.deepEqual(writes(late), [])
    assert.equal(readSelectedMachine(storage, "person-1"), saved ? "studio-mac" : null)
    assert.doesNotMatch(doc.body.textContent ?? "", /No machine to open this on yet/)
  }
  const connect = async (expected = "studio-mac") => {
    await act(async () => late.setStatus(connected))
    await settle(250)
    assert.equal(readSelectedMachine(storage, "person-1"), expected)
    assert.deepEqual(writes(first), [])
    return writes(late)
  }
  return { shell, doc, checkWaiting, connect }
}

test("3107 discovery: New Room follows the late machine without latching the first", async t => {
  const { shell, doc, checkWaiting, connect } = await duringDiscovery(t)
  await shell.click("[data-dock-start]")
  await shell.click(".agents-new-room")
  const machineRow = () => doc.querySelector<HTMLElement>("[data-new-room] [data-row='machine']")
  assert.doesNotMatch((await appears(machineRow, "machine row")).textContent ?? "", /box-node/)
  checkWaiting()
  await connect()
  assert.match(machineRow()?.textContent ?? "", /studio-mac/)
})

test("3107 discovery: Vault opens on the late machine", async t => {
  const { shell, doc, checkWaiting, connect } = await duringDiscovery(t)
  await shell.click("[data-desktop-builtin='vault']")
  await settle(100)
  checkWaiting()
  await connect()
  assert.match((await appears(() => doc.querySelector("[data-vault-unlock]"), "queued Vault")).textContent ?? "", /studio-mac/)
})

test("3107 discovery: New assistant waits for the selected machine", async t => {
  const { shell, checkWaiting, connect } = await duringDiscovery(t)
  await shell.click("[data-dock-start]")
  await shell.click("[data-action=new-assistant]")
  await settle(100)
  checkWaiting()
  const sent = await connect()
  assert.equal(sent.filter(r => "Assistants" in r).length, 1)
})

for (const action of ["send", "edit", "saved", "switch"] as const) {
  test(`3107 discovery: Desk Send while waiting (${action})`, async t => {
    const saved = action === "saved" || action === "switch"
    const { shell, doc, checkWaiting, connect } = await duringDiscovery(t, saved)
    const field = await appears(() => doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]"), "Desk prompt")
    const type = (text: string) => act(async () => {
      field.focus()
      Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value")!.set!.call(field, text)
      field.dispatchEvent(new window.Event("input", { bubbles: true }))
    })
    await type("Describe the orchard")
    await shell.click("[data-action='send-prompt']")
    if (action === "edit") await type("Revised")
    await settle(100)
    checkWaiting()
    assert.equal(doc.querySelectorAll("[data-new-room-config-field]").length, 0)
    if (action === "switch") await chooseSelectedMachine(shell, "box-node")
    const writes = await connect(action === "switch" ? "box-node" : "studio-mac")
    if (action === "edit" || action === "switch") {
      assert.deepEqual(writes, [])
      if (action === "edit") assert.equal(field.value, "Revised")
      return
    }
    const sent = writes.filter(r => "SubmitPrompt" in r)
    assert.deepEqual(writes.map(r => Object.keys(r)[0]), ["SubmitPrompt"], "wait for the saved machine’s default before trying to create one")
    assert.equal(sent.length, 1)
    assert.equal((sent[0].SubmitPrompt as { prompt: string }).prompt, "Describe the orchard")
  })
}

const twoMachines: KernelEntry[] = ["box-node", "studio-mac"].map(name => ({ kernelId: id(name), displayName: name, machineId: name, issuer: "cloud", presence: "online" }))
const defaultOne = (name: string, since: number) => ({
  assistant_id: `asst-${name}`, name: "Assistant", provider: "codex" as const, is_default: true,
  default_since_ms: since, thread: { session_id: `sess-${name}`, agent_id: `agent-${name}` }, created_at_ms: 1000,
})
/** A list of machines that arrives when the test says so. */
function lateDirectory(list: readonly KernelEntry[]) {
  let arrive = () => {}
  const arrived = new Promise<void>(resolve => { arrive = resolve })
  return { directory: { list: async () => { await arrived; return list }, onChanged: () => () => {} }, arrive: async () => { await act(async () => { arrive() }); await settle(60) } }
}

for (const firstToAnswer of ["box-node", "studio-mac"]) {
  test(`3107: with two machines that each name a default assistant, the newer one counts, also when ${firstToAnswer} answers first`, async t => {
    setViewportWidth(1440)
    const storage = memoryStorage()
    const kernels = [new FakeKernel(id("box-node")), new FakeKernel(id("studio-mac"))]
    kernels[0]!.assistants = [defaultOne("box-node", 1000)]
    kernels[1]!.assistants = [defaultOne("studio-mac", 5000)]
    const shell = await mount(t, { storage, kernels, entries: twoMachines })
    const first = kernels.find(kernel => kernel.kernelId === firstToAnswer)!
    await act(async () => { first.setStatus(connected) })
    await settle(120)
    assert.equal(shell.doc.querySelector("[data-machine-chip]")?.getAttribute("data-machine-chip") ?? null, null, "no machine is shown before the other one has answered")
    assert.equal(readSelectedMachine(storage, "person-1"), null, "and none is saved")
    await act(async () => { kernels.find(kernel => kernel !== first)!.setStatus(connected) })
    await settle(120)
    assert.equal(shell.doc.querySelector("[data-machine-chip]")?.getAttribute("data-machine-chip"), "studio-mac")
    assert.equal(readSelectedMachine(storage, "person-1"), "studio-mac")
  })
}

test("3107: a prompt sent on the Desk before the list of machines is in goes once to the saved machine, without a dialog", async t => {
  setViewportWidth(1440)
  const storage = memoryStorage()
  saveSelectedMachine(storage, "person-1", id("studio-mac"), "studio-mac")
  const kernels = [new FakeKernel(id("box-node")), new FakeKernel(id("studio-mac"))]
  kernels[1]!.startedPromptId = "orchard-1"
  kernels[1]!.assistants = [defaultOne("studio-mac", 1000)]
  const list = lateDirectory(twoMachines)
  const shell = await mount(t, { storage, kernels, directory: list.directory, entries: twoMachines })
  const field = await appears(() => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]"), "Desk prompt")
  await act(async () => {
    field.focus()
    Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value")!.set!.call(field, "Describe the orchard")
    field.dispatchEvent(new window.Event("input", { bubbles: true }))
  })
  await shell.click("[data-action='send-prompt']")
  await settle(120)
  assert.ok(shell.doc.querySelector("[data-new-room]") === null, "the New Room dialog does not open")
  assert.equal(field.value, "Describe the orchard")
  await list.arrive()
  await act(async () => { for (const kernel of kernels) kernel.setStatus(connected) })
  await settle(300)
  const sent = (kernel: FakeKernel) => kernel.requests.filter(request => "SubmitPrompt" in request || "CreateSession" in request).length
  assert.equal(sent(kernels[1]!), 1)
  assert.equal(sent(kernels[0]!), 0)
})

test("3107: Settings pressed before a machine is known stays with the machine that arrives", async t => {
  setViewportWidth(1440)
  const storage = memoryStorage()
  const kernels = [new FakeKernel(id("box-node")), new FakeKernel(id("studio-mac"))]
  const list = lateDirectory(twoMachines)
  const shell = await mount(t, { storage, kernels, directory: list.directory, entries: twoMachines })
  await shell.click("[data-dock-item='settings'], [data-desktop-builtin='settings']")
  const opened = await appears(() => shell.doc.querySelector("[data-settings-window]"), "Settings opens at once")
  await list.arrive()
  await act(async () => { for (const kernel of kernels) kernel.setStatus(connected) })
  await settle(120)
  assert.ok(shell.doc.querySelector("[data-settings-window]") === opened, "the window the person has open is not built anew when the machine arrives")
  await shell.click("[data-settings-section='accounts']")
  await settle(60)
  const shown = () => shell.doc.querySelector("[data-settings-accounts]")?.getAttribute("data-selected-machine")
  assert.equal(shown(), "box-node")
  await chooseSelectedMachine(shell, "studio-mac")
  await settle(60)
  assert.equal(shell.doc.querySelector("[data-machine-chip]")?.getAttribute("data-machine-chip"), "studio-mac")
  assert.equal(shown(), "box-node", "the open window does not follow the top bar")
})

for (const width of [1440, 390] as const) {
  test(`3107 (two tabs, ${width}px): each tab reloads on its own machine with its own unsent text, and sends to the recipient it names`, async t => {
    setViewportWidth(width)
    const browser = memoryStorage()
    const entries: KernelEntry[] = ["birch", "cedar"].map(name => ({ kernelId: id(name), displayName: name, machineId: name, issuer: "cloud", presence: "online" }))
    const open = async (tab: ReturnType<typeof tabOf>) => {
      const kernels = ["birch", "cedar"].map((name, n) => {
        const kernel = new FakeKernel(id(name))
        kernel.startedPromptId = "prompt-1"
        kernel.assistants = [{
          assistant_id: `asst-${name}`, name: `Assistant ${name}`, provider: "codex" as const, is_default: true, default_since_ms: 1000 + n,
          thread: { session_id: `sess-${name}`, agent_id: `agent-${name}` }, created_at_ms: 1000,
        }]
        return kernel
      })
      // Every page reads the tab anew, as after a reload: nothing is left in memory from the page before.
      const shell = await mount(t, { storage: tab.reloaded(), kernels, entries })
      await act(async () => { for (const kernel of kernels) kernel.setStatus(connected) })
      await settle(80)
      return { shell, kernels }
    }
    type Page = Awaited<ReturnType<typeof open>>
    const field = (page: Page) => appears(() => page.shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]"), "prompt textarea")
    const shows = async (page: Page) => [page.shell.doc.querySelector("[data-machine-chip]")?.getAttribute("data-machine-chip"), (await field(page)).value]
    const type = async (page: Page, text: string) => {
      const area = await field(page)
      const setter = Object.getOwnPropertyDescriptor(globalThis.window.HTMLTextAreaElement.prototype, "value")!.set!
      await act(async () => {
        area.focus()
        setter.call(area, text)
        area.dispatchEvent(new globalThis.window.Event("input", { bubbles: true }))
      })
      await settle(300)
    }
    const leave = async (page: Page) => {
      await act(async () => {
        page.shell.doc.defaultView!.dispatchEvent(new page.shell.doc.defaultView!.CustomEvent(preparePageReloadEvent, { detail: { build: "next", waitUntil() {} } }))
      })
      await page.shell.dispose()
    }
    const sentTo = (page: Page) => page.kernels.flatMap(kernel => kernel.requests.flatMap(request => "SubmitPrompt" in request ? [kernel.kernelId] : []))

    const tabA = tabOf(browser), tabB = tabOf(browser)
    let page = await open(tabA)
    await chooseSelectedMachine(page.shell, "birch")
    await type(page, "for birch")
    await leave(page)
    page = await open(tabB)
    await chooseSelectedMachine(page.shell, "cedar")
    await type(page, "for cedar")
    await leave(page)

    for (const [tab, machine] of [[tabA, "birch"], [tabB, "cedar"], [tabA, "birch"]] as const) {
      page = await open(tab)
      assert.deepEqual(await shows(page), [machine, `for ${machine}`], `the tab of ${machine} reloads as it was`)
      await leave(page)
    }
    page = await open(tabOf(browser))
    assert.equal((await shows(page))[0], "cedar", "a new tab starts on the machine chosen last, not on the one reloaded last")
    await leave(page)

    const recipient = () => page.shell.doc.querySelector("[data-prompt-bar]")?.getAttribute("data-composer-recipient")
    const enter = async () => {
      const area = await field(page)
      await act(async () => { area.dispatchEvent(new globalThis.window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })) })
      await settle(150)
    }
    const assistant = (machine: string) => assistantKey({ kernel_id: id(machine), id: `asst-${machine}` })
    // Nobody is in focus: the person's one default assistant gets the prompt, whichever machine the tab shows (docs/ASSISTANTS.md).
    page = await open(tabA)
    assert.equal(recipient(), `assistant:${assistant("cedar")}`)
    await enter()
    assert.deepEqual(sentTo(page), ["cedar"])
    await leave(page)

    // A copy in another tab stops being a copy when that tab edits it.
    for (const edited of [true, false]) {
      page = await open(tabA)
      await type(page, "send this once")
      await leave(page)
      const copy = tabOf(browser)
      page = await open(copy)
      assert.equal((await field(page)).value, "send this once")
      if (edited) {
        await type(page, "")
        await type(page, "keep my edits")
      }
      await leave(page)

      // No storage event reaches a sleeping page. Its saved tab state must suffice.
      page = await open(tabA)
      await enter()
      assert.deepEqual(sentTo(page), ["cedar"])
      await leave(page)
      page = await open(copy)
      assert.equal((await field(page)).value, edited ? "keep my edits" : "")
      if (!edited) {
        await enter()
        assert.deepEqual(sentTo(page), [], "a second press cannot resend the copy")
      }
      await leave(page)
      page = await open(tabOf(browser))
      assert.notEqual((await field(page)).value, "send this once", "a closed and reopened tab has no sent copy")
      await leave(page)
    }

    // The sender is reloaded and rewords the middle before it sends: the old wording is gone from a new tab and from a duplicate, unless they changed it.
    for (const [other, changed] of [["new", false], ["duplicate", false], ["duplicate", true]] as const) {
      page = await open(tabA)
      await type(page, "meet at noon on Monday")
      await leave(page)
      const second = other === "new" ? tabOf(browser) : tabA.duplicated()
      page = await open(second)
      assert.equal((await field(page)).value, "meet at noon on Monday")
      if (changed) await type(page, "meet at two on Monday")
      await leave(page)
      page = await open(tabA)
      await type(page, "meet at one on Monday")
      await enter()
      assert.deepEqual(sentTo(page), ["cedar"])
      await leave(page)
      page = await open(second)
      assert.equal((await field(page)).value, changed ? "meet at two on Monday" : "", `${other} tab, ${changed ? "changed" : "unchanged"}`)
      if (changed) await type(page, "")
      await leave(page)
    }

    // The other tab is open and still shows its copy when the sender sends. Told by the browser, it empties its field at once;
    // asleep, it was not told, and a press on the copy it still shows sends nothing.
    for (const told of [true, false]) {
      const sender = tabOf(browser)
      page = await open(sender)
      await type(page, "still shown there")
      await leave(page)
      page = await open(tabOf(browser))
      assert.equal((await field(page)).value, "still shown there")
      const from = sender.reloaded()
      const key = [...browser.values.keys()].find(name => name.startsWith("chariox.os.v1.prompt:") && browser.values.get(name)!.includes("still shown there"))!
      const savedId = decodeURIComponent(key.split(":")[2]!)
      assert.equal(holdUnsentPrompt(from, "person-1", { sendId: `s-${told}`, draftId: savedId, draft: { text: "still shown there", attachments: [] } }).saved, true)
      assert.equal(releaseUnsentPrompt(from, "person-1", `s-${told}`).saved, true)
      assert.equal((await field(page)).value, "still shown there", "the field still shows the copy")
      if (told) {
        const view = page.shell.doc.defaultView!
        await act(async () => { view.dispatchEvent(new view.StorageEvent("storage", { key })) })
        assert.equal((await field(page)).value, "", "the open page empties its field without a reload")
      }
      await enter()
      assert.deepEqual(sentTo(page), [], "the shown copy is not sent a second time")
      assert.equal((await field(page)).value, "")
      await leave(page)
    }

    // Each tab has its own assistant in focus: that one is there again after a reload, and gets the prompt.
    for (const [tab, machine] of [[tabA, "birch"], [tabB, "cedar"]] as const) {
      tab.write(focusKey("person-1"), { kind: "assistant", key: assistant(machine) })
      page = await open(tab)
      await type(page, `to the assistant of ${machine}`)
      await leave(page)
    }
    for (const [tab, machine] of [[tabA, "birch"], [tabB, "cedar"]] as const) {
      page = await open(tab)
      assert.deepEqual([...await shows(page), recipient()], [machine, `to the assistant of ${machine}`, `assistant:${assistant(machine)}`])
      await enter()
      assert.deepEqual(sentTo(page), [machine], "the prompt goes to the assistant this tab names")
      await leave(page)
    }
  })
}

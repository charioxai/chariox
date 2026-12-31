// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, useMemo } from "react"
import { createRoot } from "react-dom/client"
import {
  assistantRowFromView,
  createDataStore,
  navigatorOutline,
  startNavigator,
  type KernelDirectory,
  type KernelEntry,
  type KernelEventRecord,
  type KernelId,
  type KernelLink,
  type KernelLinkStatus,
  type KernelRequest,
  type Navigator,
  type OutlineKernel,
  type PasskeyPopupEntry,
  type PasskeyPopupState,
} from "@chariox/terminal-domain"

import { AssistantsWindow } from "./assistants/assistants-window.js"
import { DataProvider } from "./data/data-context.js"
import { usePersonAgents } from "./data/use-person-agents.js"
import { AboutPanel } from "./device-settings/about-panel.js"
import { KernelRows } from "./kernel-choices.js"
import { PromptSettings } from "./prompt-settings.js"
import { MachineChip } from "./machine-chip.js"
import { machineTree, TreeOrder } from "./machines/process-tree.js"
import { OriginBadge } from "./notification-center/origin-badge.js"
import { PasskeyPopup } from "./passkey-popup.js"
import { SelectedMachineContext } from "./selected-machine.js"
import { SettingsKernelInventory } from "./settings-kernel-inventory.js"
import { useStore } from "./use-store.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })

class FakeLink implements KernelLink {
  statusValue: KernelLinkStatus = { state: "connecting" }
  private readonly statusListeners = new Set<(status: KernelLinkStatus) => void>()
  private readonly eventListeners = new Set<(event: KernelEventRecord) => void>()
  constructor(readonly kernelId: KernelId, private readonly machines: () => unknown[] = () => []) {}
  async send<TResponse>(request: KernelRequest): Promise<TResponse> {
    if ("GetRoomListSnapshot" in request) {
      return {
        RoomListSnapshot: {
          snapshot: {
            schema_version: 14,
            inventory_version: "v1",
            structural_version: "s1",
            activity_revision: "a1",
            sessions_total: 1,
            projects: [{ id: "p1", name: "Core", status: "active" }],
            sessions: [{
              id: `room-${this.kernelId}`,
              alias: `Room ${this.kernelId}`,
              project_id: "p1",
              repository_state: null,
              status: "Active",
              last_activity_at_ms: 100,
              created_at_ms: 100,
              workflows: [],
              agents: [{
                id: `agent-${this.kernelId}`,
                alias: `Agent ${this.kernelId}`,
                agent_ref: null,
                created_at_ms: 100,
                provider: "codex",
                directory: null,
                worktree_label: null,
                runtime_placement: null,
                activity: { working: false, unread_idle_output: false, error: false },
              }],
            }],
          },
        },
      } as TResponse
    }
    if ("ListRemoteMachines" in request) return { RemoteMachinesListed: { machines: this.machines(), offline_machines: [] } } as TResponse
    return {} as TResponse
  }
  onEvent(handler: (event: KernelEventRecord) => void) { this.eventListeners.add(handler); return () => { this.eventListeners.delete(handler) } }
  async watchRoomList() {}
  async watchResources() { return [] }
  async watchSession() {}
  async unwatchSession() {}
  status() { return this.statusValue }
  onStatus(listener: (status: KernelLinkStatus) => void) { this.statusListeners.add(listener); return () => { this.statusListeners.delete(listener) } }
  async close() {}
  setStatus(status: KernelLinkStatus) { this.statusValue = status; for (const listener of [...this.statusListeners]) listener(status) }
  emit(event: unknown) { for (const listener of [...this.eventListeners]) listener(event as KernelEventRecord) }
}

const passThroughOrder = new TreeOrder()

function LiveRenameHarness({ navigator, selectedId, compact, promptOrigin }: {
  readonly navigator: Navigator
  readonly selectedId: KernelId
  readonly compact: boolean
  readonly promptOrigin: KernelId
}) {
  const kernels = useStore(navigator.kernels)
  const rooms = useStore(navigator.rooms)
  const agents = useStore(navigator.agents)
  const outline = useMemo(() => navigatorOutline(kernels, rooms, agents), [kernels, rooms, agents])
  const selected = outline.find(k => k.id === selectedId) ?? outline[0] ?? null
  const personAgents = usePersonAgents(navigator)
  const tree = useMemo(() => machineTree(outline, kernels, {}, new Map(), {}, passThroughOrder), [outline, kernels])
  const machineNameOf = (id: string) => outline.find(kernel => kernel.id === id)?.name
  const passkeyEntry: PasskeyPopupEntry = {
    key: `${promptOrigin}:ask-1`,
    origin: promptOrigin,
    confirmed: true,
    prompt: {
      interactionId: "ask-1",
      sessionId: "kernel-access",
      kind: "sudo",
      title: "Approve sudo",
      message: "Allow action",
      approveChoiceId: "approve",
      refuseChoiceId: "refuse",
      sessionAlias: "Ops",
      sudo_request: {
        task_summary: "Run check",
        task: "Run check",
        session_name: "Ops",
      },
    } as unknown as PasskeyPopupEntry["prompt"],
    answer: async () => {},
  }
  const passkeyState: PasskeyPopupState = { entries: [passkeyEntry], focus: null }

  return (
    <SelectedMachineContext.Provider value={{ kernel: selected, select: () => {} }}>
      <div data-surface="top-bar">
        <MachineChip navigator={navigator} kernels={outline} compact={compact} />
      </div>
      <div data-surface="machine-list">
        {tree.map(machine => (
          <div key={machine.id} data-machine-node={machine.id}>
            <span data-machine-label>{machine.label}</span>
            {machine.children.map(child => (
              <span key={child.id} data-kernel-label={child.kernelId}>{child.label}</span>
            ))}
          </div>
        ))}
      </div>
      <div data-surface="agents-list">
        {personAgents?.rows.map(row => (
          <span key={`${row.kernel_id}:${row.agent_id}`} data-agent-machine={row.kernel_id}>{row.machine}</span>
        ))}
      </div>
      <div data-surface="settings">
        <SettingsKernelInventory kernels={outline} remove={undefined} />
        {selected ? <AboutPanel kernel={{ id: selected.id, name: selected.name, hardwareModel: null }} /> : null}
      </div>
      <div data-surface="question-cards">
        <PasskeyPopup state={passkeyState} machineName={machineNameOf} />
      </div>
    </SelectedMachineContext.Provider>
  )
}

test("row 1625: renaming a machine updates top bar, machine list, agents list, Settings, and question cards live on desktop and phone width without reload", async t => {
  const entries: KernelEntry[] = [
    { kernelId: "host" as KernelId, displayName: "Host", machineId: "m-host", machineName: "Host", issuer: "cloud", presence: "online" },
    { kernelId: "peer" as KernelId, displayName: "Peer", machineId: "m-peer", machineName: "Peer", issuer: "cloud", presence: "online" },
  ]
  const directory: KernelDirectory = {
    list: async () => entries,
    onChanged: () => () => {},
  }
  const links = new Map<string, FakeLink>()
  const data = createDataStore({ principal: "owner", persistence: null })
  const navigator = startNavigator({
    directory,
    data,
    openKernelLink(id) {
      const link = new FakeLink(id)
      links.set(id, link)
      return link
    },
  })
  const hostEl = document.body.appendChild(document.createElement("div"))
  const root = createRoot(hostEl)
  t.after(async () => {
    await act(async () => { root.unmount() })
    hostEl.remove()
    await navigator.close()
  })

  await settle()
  links.get("host")!.setStatus({ state: "ready", protocol: 1051 })
  links.get("peer")!.setStatus({ state: "ready", protocol: 1051 })
  await settle()

  // Desktop width first, watching `host`
  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <LiveRenameHarness navigator={navigator} selectedId={"host" as KernelId} compact={false} promptOrigin={"host" as KernelId} />
      </DataProvider>,
    )
  })
  await settle()

  const assertAllSurfacesShow = (kernelId: string, expected: string) => {
    const topBar = hostEl.querySelector('[data-surface="top-bar"]')!.textContent ?? ""
    const machineLabels = [...hostEl.querySelectorAll('[data-surface="machine-list"] [data-machine-label]')].map(el => el.textContent)
    const kernelLabel = hostEl.querySelector(`[data-surface="machine-list"] [data-kernel-label="${kernelId}"]`)?.textContent
    const agentMachine = hostEl.querySelector(`[data-surface="agents-list"] [data-agent-machine="${kernelId}"]`)?.textContent
    const settingsText = hostEl.querySelector('[data-surface="settings"]')!.textContent ?? ""
    const cardText = document.body.querySelector('[data-sudo-labels]')?.textContent ?? ""

    assert.ok(topBar.includes(expected), `top bar expected "${expected}", got "${topBar}"`)
    assert.ok(machineLabels.includes(expected), `machine list machine node expected "${expected}", got ${JSON.stringify(machineLabels)}`)
    assert.equal(kernelLabel, expected, `machine list kernel node expected "${expected}", got "${kernelLabel}"`)
    assert.equal(agentMachine, expected, `agents list expected "${expected}", got "${agentMachine}"`)
    assert.ok(settingsText.includes(expected), `Settings expected "${expected}", got "${settingsText}"`)
    assert.ok(cardText.includes(expected), `question card expected "${expected}", got "${cardText}"`)
  }

  assertAllSurfacesShow("host", "Host")

  // Cell 1 + Cell 5: Same-machine rename, two renames in a row (Host -> Desk Mac -> Studio Mac)
  await act(async () => {
    links.get("host")!.emit({
      event: "relay_status_changed",
      status: { daemon_id: "host", machine_id: "m-host", machine_alias: "Desk Mac", os_machine_name: "host-os", machine_name_chosen: true },
    })
  })
  assertAllSurfacesShow("host", "Desk Mac")

  await act(async () => {
    links.get("host")!.emit({
      event: "relay_status_changed",
      status: { daemon_id: "host", machine_id: "m-host", machine_alias: "Studio Mac", os_machine_name: "host-os", machine_name_chosen: true },
    })
  })
  assertAllSurfacesShow("host", "Studio Mac")

  // Cell 2 + Cell 3: Phone width (compact=true), watching `peer` renamed from another machine via remote_machines_changed
  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <LiveRenameHarness navigator={navigator} selectedId={"peer" as KernelId} compact={true} promptOrigin={"peer" as KernelId} />
      </DataProvider>,
    )
  })
  await settle()
  assertAllSurfacesShow("peer", "Peer")

  await act(async () => {
    links.get("host")!.emit({
      event: "remote_machines_changed",
      machines: [{ machine_id: "m-peer", machine_alias: "Pocket Server", display_name: "Pocket Server", presence: "online", kernels: [{ kernel_id: "peer", local_protocol: 1051 }] }],
      offline_machines: [],
    })
  })
  assertAllSurfacesShow("peer", "Pocket Server")

  // Cell 4: Peer offline during rename, then reconnects with fresh name from RelayStatus
  await act(async () => {
    links.get("peer")!.setStatus({ state: "unreachable", reason: "offline" })
    links.get("peer")!.setStatus({ state: "ready", protocol: 1051, machineName: "Pocket Server 2" } as KernelLinkStatus)
  })
  assertAllSurfacesShow("peer", "Pocket Server 2")
})

test("row 2436: two kernels on the same computer keep independent names across rename and reset, and show short kernel ids in machine lists", async t => {
  const entries: KernelEntry[] = [
    { kernelId: "kernel-aaaa1111" as KernelId, displayName: "ns3042610", machineId: "m-b3", machineName: "ns3042610", issuer: "cloud", presence: "online" },
    { kernelId: "kernel-bbbb2222" as KernelId, displayName: "ns3042610-2", machineId: "m-b3", machineName: "ns3042610-2", issuer: "cloud", presence: "online" },
    { kernelId: "kernel-cccc3333" as KernelId, displayName: "Studio", machineId: "m-solo", machineName: "Studio", issuer: "cloud", presence: "online" },
  ]
  const directory: KernelDirectory = {
    list: async () => entries,
    onChanged: () => () => {},
  }
  const links = new Map<string, FakeLink>()
  const data = createDataStore({ principal: "owner", persistence: null })
  const navigator = startNavigator({
    directory,
    data,
    openKernelLink(id) {
      const link = new FakeLink(id)
      links.set(id, link)
      return link
    },
  })
  const hostEl = document.body.appendChild(document.createElement("div"))
  const root = createRoot(hostEl)
  t.after(async () => {
    await act(async () => { root.unmount() })
    hostEl.remove()
    await navigator.close()
  })

  await settle()
  for (const link of links.values()) link.setStatus({ state: "ready", protocol: 1103 })
  await settle()

  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <LiveRenameHarness navigator={navigator} selectedId={"kernel-aaaa1111" as KernelId} compact={false} promptOrigin={"kernel-aaaa1111" as KernelId} />
      </DataProvider>,
    )
  })
  await settle()

  // Settings > Machines distinguishes the two kernels on m-b3 with their short kernel ids, while solo computer m-solo omits any extra tag.
  const rowA = hostEl.querySelector('[data-surface="settings"] [data-settings-kernel="kernel-aaaa1111"]')!.textContent ?? ""
  const rowB = hostEl.querySelector('[data-surface="settings"] [data-settings-kernel="kernel-bbbb2222"]')!.textContent ?? ""
  const rowSolo = hostEl.querySelector('[data-surface="settings"] [data-settings-kernel="kernel-cccc3333"]')!.textContent ?? ""
  assert.ok(rowA.includes("ns3042610") && rowA.includes("aaaa1111"), `rowA expected name + short id, got "${rowA}"`)
  assert.ok(rowB.includes("ns3042610-2") && rowB.includes("bbbb2222"), `rowB expected name + short id, got "${rowB}"`)
  assert.ok(rowSolo.includes("Studio") && !rowSolo.includes("cccc3333"), `solo row must not show extra id tag, got "${rowSolo}"`)

  // Rename kernel-aaaa1111 -> asst-test-r2-kernel: only kernel-aaaa1111 changes; kernel-bbbb2222 keeps ns3042610-2.
  await act(async () => {
    links.get("kernel-aaaa1111")!.emit({
      event: "relay_status_changed",
      status: { daemon_id: "kernel-aaaa1111", machine_id: "m-b3", machine_alias: "asst-test-r2-kernel", os_machine_name: "ns3042610", machine_name_chosen: true },
    })
  })
  assert.equal(hostEl.querySelector('[data-surface="machine-list"] [data-kernel-label="kernel-aaaa1111"]')?.textContent, "asst-test-r2-kernel")
  assert.equal(hostEl.querySelector('[data-surface="machine-list"] [data-kernel-label="kernel-bbbb2222"]')?.textContent, "ns3042610-2")
  assert.ok((hostEl.querySelector('[data-surface="settings"] [data-settings-kernel="kernel-aaaa1111"]')!.textContent ?? "").includes("asst-test-r2-kernel"))
  assert.ok((hostEl.querySelector('[data-surface="settings"] [data-settings-kernel="kernel-bbbb2222"]')!.textContent ?? "").includes("ns3042610-2"))

  // Reset kernel-aaaa1111 -> ns3042610: updates live without reload while kernel-bbbb2222 stays ns3042610-2.
  await act(async () => {
    links.get("kernel-aaaa1111")!.emit({
      event: "relay_status_changed",
      status: { daemon_id: "kernel-aaaa1111", machine_id: "m-b3", machine_alias: "ns3042610", os_machine_name: "ns3042610", machine_name_chosen: false },
    })
  })
  assert.equal(hostEl.querySelector('[data-surface="machine-list"] [data-kernel-label="kernel-aaaa1111"]')?.textContent, "ns3042610")
  assert.equal(hostEl.querySelector('[data-surface="machine-list"] [data-kernel-label="kernel-bbbb2222"]')?.textContent, "ns3042610-2")
})

function animationFrames(t: test.TestContext) {
  const prevRaf = window.requestAnimationFrame
  const prevCaf = window.cancelAnimationFrame
  window.requestAnimationFrame = (cb: FrameRequestCallback) => setTimeout(() => cb(Date.now()), 0) as unknown as number
  window.cancelAnimationFrame = (id: number) => clearTimeout(id)
  t.after(() => {
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCaf
  })
}

test("row 2436: the reporting kernel is absent from its own machine list, so its label cannot name the remaining sibling", async t => {
  animationFrames(t)
  const a = "kernel-aaaa1111" as KernelId, b = "kernel-bbbb2222" as KernelId
  const names = new Map([[a, "desk"], [b, "round-m3"]])
  let sharedName = "round-m3"
  const machine = () => ({
    machine_id: "same-host", presence: "online", machine_alias: sharedName, display_name: sharedName,
    kernels: [{ kernel_id: b, local_protocol: 1117 }],
  })
  const directory: KernelDirectory = {
    list: async () => [...names].map(([kernelId, name]) => ({
      kernelId, machineId: "same-host", displayName: name, machineName: name, issuer: "cloud", presence: "online",
    })),
    onChanged: () => () => {},
  }
  async function open() {
    const links = new Map<KernelId, FakeLink>()
    const data = createDataStore({ principal: "owner", persistence: null })
    const navigator = startNavigator({
      directory, data,
      openKernelLink(id) {
        const link = new FakeLink(id, () => id === a ? [machine()] : [])
        links.set(id, link)
        return link
      },
    })
    const host = document.body.appendChild(document.createElement("div"))
    const root = createRoot(host)
    const close = async () => {
      await act(async () => root.unmount())
      host.remove()
      await navigator.close()
    }
    await settle()
    for (const [id, name] of names) links.get(id)!.setStatus({ state: "ready", protocol: 1117, machineName: name })
    await settle()
    await act(async () => root.render(<DataProvider store={data}>
      <DisambiguatedMachinesHarness navigator={navigator} prompts />
    </DataProvider>))
    const check = () => {
      for (const [id, name] of names) {
        assert.equal(host.querySelector(`[data-agent-machine="${id}"]`)?.textContent, name, `agent on ${id}`)
        assert.equal(host.querySelector(`[data-settings-kernel="${id}"] .kernel-choice-name`)?.firstChild?.textContent, name, `picker for ${id}`)
        assert.equal(host.querySelector(`[data-prompt-for="${id}"] .prompt-setting-kernel`)?.getAttribute("data-tooltip"), `Machine: ${name}`)
        assert.ok(host.querySelector('[data-surface="assistants"]')?.textContent?.includes(name), `assistant on ${id}`)
      }
    }
    return { check, close, source: links.get(a)! }
  }
  const first = await open()
  try {
    first.check()
    sharedName = "round-m2"
    names.set(a, sharedName)
    await act(async () => {
      first.source.emit({ event: "relay_status_changed", status: { daemon_id: a, machine_id: "same-host", machine_alias: names.get(a), machine_name_chosen: true } })
      first.source.emit({ event: "remote_machines_changed", machines: [machine()], offline_machines: [] })
    })
    first.check()
  } finally { await first.close() }
  const reload = await open()
  t.after(reload.close)
  reload.check()
  const second = await open()
  t.after(second.close)
  second.check()
  reload.check()
})

function DisambiguatedMachinesHarness({ navigator, prompts }: { readonly navigator: Navigator; readonly prompts?: boolean }) {
  const kernels = useStore(navigator.kernels)
  const rooms = useStore(navigator.rooms)
  const agents = useStore(navigator.agents)
  const outline = useMemo(() => navigatorOutline(kernels, rooms, agents), [kernels, rooms, agents])
  const outlineById = useMemo(
    () => Object.fromEntries(outline.map(kernel => [kernel.id, kernel])) as Readonly<Record<string, OutlineKernel>>,
    [outline],
  )
  const personAgents = usePersonAgents(navigator)
  const assistants = useMemo(() => outline.map(kernel => assistantRowFromView(kernel.id, {
    assistant_id: `asst-${kernel.id}`,
    name: `Helper ${kernel.id.slice(-4).toUpperCase()}`,
    is_default: true,
    default_since_ms: 100,
    provider: "codex",
    model: "gpt-5",
    account_profile: null,
    effort: null,
    activity: "idle",
    created_at_ms: 100,
    machine_alias: "ns3042610",
    thread: { session_id: `room-${kernel.id}`, agent_id: `agent-${kernel.id}` },
  }, { machineName: kernel.name })), [outline])

  return (
    <SelectedMachineContext.Provider value={{ kernel: outline[0] ?? null, select: () => {} }}>
      <div data-surface="machine-menu">
        <KernelRows kernels={outline} selected={outline[0]?.id} choose={() => {}} />
      </div>
      <div data-surface="agents-list">
        {personAgents?.rows.map(row => (
          <span key={`${row.kernel_id}:${row.agent_id}`} data-agent-machine={row.kernel_id}>{row.machine}</span>
        ))}
      </div>
      {prompts && outline.map(kernel => <div key={kernel.id} data-prompt-for={kernel.id}>
        <PromptSettings navigator={navigator} agent={{ kernelId: kernel.id, sessionId: `room-${kernel.id}`, agentId: `agent-${kernel.id}` }}
          kernelName={kernel.name} working={false} assistantMode
          reported={{ provider: "codex", model: "gpt-5", accountProfile: "", worktree: "", effort: "", mode: "build", permission: "required" }} />
      </div>)}
      <div data-surface="assistants">
        <AssistantsWindow
          tab={{ id: "assistants", title: "Assistants", kind: "assistants" }}
          navigator={navigator}
          kernels={outline}
          assistants={assistants}
          selectedKey={null}
          focused={true}
          onSelect={() => {}}
          onCreate={() => {}}
          onSetDefault={() => {}}
        />
      </div>
      <div data-surface="notices">
        {outline.map(kernel => (
          <div key={kernel.id} data-notice-machine={kernel.id}>
            <OriginBadge
              origin={{ kind: "room_agent", label: "Room agent", appId: null, appName: null, agentId: null, agentName: null, roomTitle: null, itemTarget: null }}
              machineName={kernel.name}
              kernelId={kernel.id}
              kernelsById={outlineById}
              roomTitle={`Room ${kernel.id}`}
            />
          </div>
        ))}
      </div>
    </SelectedMachineContext.Provider>
  )
}

test("row 2346: four same-named machines keep their short endings across machine menu, agents list, Assistants, and notices through live rename and offline/back", async t => {
  animationFrames(t)
  let entries: KernelEntry[] = [
    { kernelId: "k-20a7" as KernelId, displayName: "ns3042610 (20A7)", machineId: "machine-000020a7", machineName: "ns3042610 (20A7)", issuer: "cloud", presence: "online" },
    { kernelId: "k-9afb" as KernelId, displayName: "ns3042610 (9AFB)", machineId: "machine-00009afb", machineName: "ns3042610 (9AFB)", issuer: "cloud", presence: "online" },
    { kernelId: "k-aee8" as KernelId, displayName: "ns3042610 (AEE8)", machineId: "machine-0000aee8", machineName: "ns3042610 (AEE8)", issuer: "cloud", presence: "online" },
    { kernelId: "k-rev1" as KernelId, displayName: "ns3042610 (REV1)", machineId: "machine-0000rev1", machineName: "ns3042610 (REV1)", issuer: "cloud", presence: "online" },
  ]
  const listeners = new Set<() => void>()
  const directory: KernelDirectory = {
    list: async () => entries,
    onChanged: listener => { listeners.add(listener); return () => { listeners.delete(listener) } },
  }
  const links = new Map<string, FakeLink>()
  const data = createDataStore({ principal: "owner", persistence: null })
  const navigator = startNavigator({
    directory,
    data,
    openKernelLink(id) {
      const link = new FakeLink(id)
      links.set(id, link)
      return link
    },
  })
  const hostEl = document.body.appendChild(document.createElement("div"))
  const root = createRoot(hostEl)
  t.after(async () => {
    await act(async () => { root.unmount() })
    hostEl.remove()
    await navigator.close()
  })

  await settle()
  for (const id of ["k-20a7", "k-9afb", "k-aee8", "k-rev1"]) {
    links.get(id)!.setStatus({ state: "ready", protocol: 1100, machineName: "ns3042610" } as KernelLinkStatus)
  }
  await settle()

  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <DisambiguatedMachinesHarness navigator={navigator} />
      </DataProvider>,
    )
  })
  await settle()

  const assertFourSurfaces = (expectedByKernel: Readonly<Record<string, string>>, onlineOnly = false) => {
    const menuText = hostEl.querySelector('[data-surface="machine-menu"]')!.textContent ?? ""
    const assistantsText = hostEl.querySelector('[data-surface="assistants"]')!.textContent ?? ""
    for (const [id, expected] of Object.entries(expectedByKernel)) {
      const noticeText = hostEl.querySelector(`[data-notice-machine="${id}"]`)?.textContent ?? ""
      assert.ok(noticeText.includes(expected), `notices(${id}) expected "${expected}", got "${noticeText}"`)
      assert.ok(assistantsText.includes(expected), `assistants(${id}) expected "${expected}", got "${assistantsText}"`)
      if (!onlineOnly || id !== "k-aee8") {
        assert.ok(menuText.includes(expected), `machine menu(${id}) expected "${expected}", got "${menuText}"`)
        const agentMachine = hostEl.querySelector(`[data-surface="agents-list"] [data-agent-machine="${id}"]`)?.textContent
        assert.equal(agentMachine, expected, `agents list(${id}) expected "${expected}", got "${agentMachine}"`)
      }
    }
  }

  assertFourSurfaces({
    "k-20a7": "ns3042610 (20A7)",
    "k-9afb": "ns3042610 (9AFB)",
    "k-aee8": "ns3042610 (AEE8)",
    "k-rev1": "ns3042610 (REV1)",
  })

  // Live rename of 20A7 -> "build-box" stands alone across all four surfaces while the other three keep their short endings.
  await act(async () => {
    links.get("k-20a7")!.emit({
      event: "relay_status_changed",
      status: { daemon_id: "k-20a7", machine_id: "machine-000020a7", machine_alias: "build-box", os_machine_name: "ns3042610", machine_name_chosen: true },
    })
  })
  assertFourSurfaces({
    "k-20a7": "build-box",
    "k-9afb": "ns3042610 (9AFB)",
    "k-aee8": "ns3042610 (AEE8)",
    "k-rev1": "ns3042610 (REV1)",
  })

  // AEE8 goes offline and returns online reporting raw "ns3042610": keeps "(AEE8)" throughout.
  const seen = Date.now() - 10_000
  await act(async () => {
    links.get("k-aee8")!.setStatus({ state: "unreachable", reason: "offline" })
    entries = entries.map(item => item.kernelId === "k-20a7"
      ? { ...item, displayName: "build-box", machineName: "build-box" }
      : item.kernelId === "k-aee8"
        ? { ...item, presence: "offline", lastSeenAt: seen }
        : item)
    for (const listener of listeners) listener()
  })
  await settle()
  assertFourSurfaces({
    "k-20a7": "build-box",
    "k-9afb": "ns3042610 (9AFB)",
    "k-aee8": "ns3042610 (AEE8)",
    "k-rev1": "ns3042610 (REV1)",
  }, true)

  await act(async () => {
    entries = entries.map(item => item.kernelId === "k-aee8" ? { ...item, presence: "online", lastSeenAt: Date.now() } : item)
    for (const listener of listeners) listener()
    links.get("k-aee8")!.setStatus({ state: "ready", protocol: 1100, machineName: "ns3042610" } as KernelLinkStatus)
  })
  await settle()
  assertFourSurfaces({
    "k-20a7": "build-box",
    "k-9afb": "ns3042610 (9AFB)",
    "k-aee8": "ns3042610 (AEE8)",
    "k-rev1": "ns3042610 (REV1)",
  })
})

test("row 2346: narrow machine names keep bracketed short endings intact and truncate only the base name", async () => {
  const { splitMachineName, MachineName } = await import("./machine-name.js")
  const { terminalOsStyles } = await import("./styles.js")
  const { notificationCenterStyles } = await import("./notification-center/notification-center-styles.js")
  const { renderToStaticMarkup } = await import("react-dom/server")

  assert.deepEqual(splitMachineName("box-node-7e623f612ab14d3c (53AB)"), {
    base: "box-node-7e623f612ab14d3c",
    suffix: " (53AB)",
  })
  assert.deepEqual(splitMachineName("mac-studio-2 (A93D)"), {
    base: "mac-studio-2",
    suffix: " (A93D)",
  })
  assert.deepEqual(splitMachineName("build-box"), {
    base: "build-box",
    suffix: null,
  })
  assert.deepEqual(splitMachineName("Mac (work)"), {
    base: "Mac (work)",
    suffix: null,
  })

  const splitHtml = renderToStaticMarkup(<MachineName name="box-node-7e623f612ab14d3c (53AB)" />)
  assert.match(splitHtml, /class="machine-name-split"/)
  assert.match(splitHtml, /class="machine-name-base">box-node-7e623f612ab14d3c<\/span>/)
  assert.match(splitHtml, /class="machine-name-suffix"> \(53AB\)<\/span>/)

  const plainHtml = renderToStaticMarkup(<MachineName name="build-box" />)
  assert.doesNotMatch(plainHtml, /machine-name-split/)
  assert.match(plainHtml, />build-box</)

  // CSS rules ensure only the base shrinks with ellipsis while the bracketed suffix never shrinks or clips,
  // .machine-name-split beats .agent-option-choice > span specificity (0,2,1) in machine chooser menus,
  // narrow Settings > Machines rows wrap actions instead of crushing the name beside Restart / Unlink,
  // and phone notification card origins stay confined left of the timestamp with the icon beside the title.
  assert.match(terminalOsStyles, /span\.machine-name-split\s*\{[^}]*display:\s*inline-flex/)
  assert.match(terminalOsStyles, /\.machine-name-base\s*\{[^}]*text-overflow:\s*ellipsis/)
  assert.match(terminalOsStyles, /\.machine-name-suffix\s*\{[^}]*flex:\s*0 0 auto/)
  assert.match(terminalOsStyles, /\.agent-option-choice\s*>\s*span\.agent-option-choice-label\s*\{[^}]*display:\s*flex/)
  assert.match(terminalOsStyles, /\[data-settings-kernel\]\.settings-kernel-management-row:not\(\.settings-app-row\)\s*\{[^}]*flex-wrap:\s*wrap/)
  assert.match(notificationCenterStyles, /\.center-card-kind\s*\{[^}]*flex:\s*1 1 0/)
  assert.match(notificationCenterStyles, /\.center-card \.center-origin\s*\{[^}]*display:\s*block;[^}]*min-width:\s*0;[^}]*max-width:\s*100%/)
  assert.match(notificationCenterStyles, /\.center-origin-head\s*\{[^}]*display:\s*inline-flex/)
  const badgeHtml = renderToStaticMarkup(
    <OriginBadge
      origin={{ kind: "chariox", label: "External process (PID 58316)", appId: null, appName: null, agentId: null, agentName: null, roomTitle: null, itemTarget: null }}
      machineName="box-node-7e623f612ab14d3c (96D9)"
    />,
  )
  assert.match(badgeHtml, /class="center-origin-head"[^>]*>.*class="center-origin-label">External process \(PID 58316\)<\/span><\/span>/)
})

test("row 2346: two same-named machines on one computer keep the same ending across every surface, omit duplicate menu subtitles, and preserve phone bracket spacing", async t => {
  animationFrames(t)
  const { phoneWorkSheetStyles } = await import("./phone-work-sheet-styles.js")
  const { phoneServiceStyles } = await import("./phone-service-styles.js")
  assert.match(phoneWorkSheetStyles, /\.agent-option-choice span:not\(\.machine-name-suffix\)\s*\{\s*white-space:\s*normal/)
  assert.match(phoneServiceStyles, /\.nav-row span:not\(\.machine-name-suffix\)/)

  const entries: KernelEntry[] = [
    { kernelId: "kernel-55667788" as KernelId, displayName: "round-m3", machineId: "m-workbox", machineName: "round-m3", issuer: "cloud", presence: "online" },
    { kernelId: "kernel-11223344" as KernelId, displayName: "round-m3", machineId: "m-workbox", machineName: "round-m3", issuer: "cloud", presence: "online" },
    { kernelId: "kernel-aaaa1111" as KernelId, displayName: "workbox", machineId: "m-workbox", machineName: "workbox", issuer: "cloud", presence: "online" },
    { kernelId: "kernel-bbbb2222" as KernelId, displayName: "workbox-2", machineId: "m-workbox", machineName: "workbox-2", issuer: "cloud", presence: "online" },
  ]
  const directory: KernelDirectory = {
    list: async () => entries,
    onChanged: () => () => {},
  }
  const links = new Map<string, FakeLink>()
  const data = createDataStore({ principal: "owner", persistence: null })
  const navigator = startNavigator({
    directory,
    data,
    openKernelLink(id) {
      const link = new FakeLink(id)
      links.set(id, link)
      return link
    },
  })
  const hostEl = document.body.appendChild(document.createElement("div"))
  const root = createRoot(hostEl)
  t.after(async () => {
    await act(async () => { root.unmount() })
    hostEl.remove()
    await navigator.close()
  })

  await settle()
  links.get("kernel-55667788")!.setStatus({ state: "ready", protocol: 1100, machineName: "round-m3" } as KernelLinkStatus)
  links.get("kernel-11223344")!.setStatus({ state: "ready", protocol: 1100, machineName: "round-m3" } as KernelLinkStatus)
  links.get("kernel-aaaa1111")!.setStatus({ state: "ready", protocol: 1100, machineName: "workbox" } as KernelLinkStatus)
  links.get("kernel-bbbb2222")!.setStatus({ state: "ready", protocol: 1100, machineName: "workbox" } as KernelLinkStatus)
  await settle()

  const SameComputerHarness = () => {
    const kernels = useStore(navigator.kernels)
    const rooms = useStore(navigator.rooms)
    const agents = useStore(navigator.agents)
    const outline = useMemo(() => navigatorOutline(kernels, rooms, agents), [kernels, rooms, agents])
    const tree = useMemo(() => machineTree(outline, kernels, {}, new Map(), {}, new TreeOrder()), [outline, kernels])
    return (
      <>
        <SelectedMachineContext.Provider value={{ kernel: outline[0] ?? null, select: () => {} }}>
          <div data-surface="top-bar">
            <MachineChip navigator={navigator} kernels={outline} />
          </div>
        </SelectedMachineContext.Provider>
        <DisambiguatedMachinesHarness navigator={navigator} prompts />
        <div data-surface="machines-window">
          {tree.map(machine => (
            <div key={machine.id} data-computer-label={machine.label}>
              {machine.children.map(child => (
                <div key={child.id} data-instance-label={child.label} data-instance-detail={child.detail ?? ""} />
              ))}
            </div>
          ))}
        </div>
      </>
    )
  }

  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <SameComputerHarness />
      </DataProvider>,
    )
  })
  await settle()

  // Top bar
  const topBar = hostEl.querySelector('[data-surface="top-bar"]')!.textContent ?? ""
  assert.ok(topBar.includes("round-m3 (3344)"), `top bar expected round-m3 (3344), got "${topBar}"`)

  // Machine menu: every row is already distinct by its name, so no redundant second-line short ID is shown.
  const menuRows = [...hostEl.querySelectorAll('[data-surface="machine-menu"] [data-settings-kernel]')].map(row => ({
    id: row.getAttribute("data-settings-kernel"),
    name: row.querySelector("[data-owner-view-row]")?.textContent ?? "",
    detail: row.querySelector(".kernel-choice-name small")?.textContent ?? "",
  }))
  assert.deepEqual(menuRows, [
    { id: "kernel-11223344", name: "round-m3 (3344)", detail: "" },
    { id: "kernel-55667788", name: "round-m3 (7788)", detail: "" },
    { id: "kernel-aaaa1111", name: "workbox", detail: "" },
    { id: "kernel-bbbb2222", name: "workbox-2", detail: "" },
  ])
  const assistantsText = hostEl.querySelector('[data-surface="assistants"]')!.textContent ?? ""
  const filterButton = hostEl.querySelector<HTMLButtonElement>('[data-surface="assistants"] [data-assistants-window-machine-filter]')
  assert.ok(filterButton, "Assistants machine filter button must be rendered")
  await act(async () => { filterButton.click() })
  await settle()
  const filterMenuText = document.body.querySelector('[role="menu"][aria-label="Assistant machine"]')?.textContent ?? ""
  assert.ok(filterMenuText.includes("round-m3 (3344)"), `assistants filter expected round-m3 (3344), got "${filterMenuText}"`)
  assert.ok(filterMenuText.includes("round-m3 (7788)"), `assistants filter expected round-m3 (7788), got "${filterMenuText}"`)
  for (const [id, expected] of [
    ["kernel-55667788", "round-m3 (7788)"],
    ["kernel-11223344", "round-m3 (3344)"],
    ["kernel-aaaa1111", "workbox"],
    ["kernel-bbbb2222", "workbox-2"],
  ] as const) {
    assert.equal(hostEl.querySelector(`[data-surface="agents-list"] [data-agent-machine="${id}"]`)?.textContent, expected)
    assert.ok(assistantsText.includes(expected), `assistants expected ${expected}, got "${assistantsText}"`)
    assert.ok((hostEl.querySelector(`[data-prompt-for="${id}"]`)?.textContent ?? "").includes(expected), `prompt bar expected ${expected}`)
    assert.ok((hostEl.querySelector(`[data-notice-machine="${id}"]`)?.textContent ?? "").includes(expected), `notices expected ${expected}`)
  }

  // Machines window: computer row keeps "round-m3" unchanged, while each instance carries the same machine name as every other surface plus its short kernel ID.
  const computer = hostEl.querySelector('[data-surface="machines-window"] [data-computer-label]')
  assert.equal(computer?.getAttribute("data-computer-label"), "round-m3")
  const instances = [...hostEl.querySelectorAll('[data-surface="machines-window"] [data-instance-label]')].map(el => ({
    label: el.getAttribute("data-instance-label"),
    detail: el.getAttribute("data-instance-detail"),
  }))
  assert.deepEqual(instances, [
    { label: "round-m3 (3344)", detail: "11223344" },
    { label: "round-m3 (7788)", detail: "55667788" },
    { label: "workbox", detail: "aaaa1111" },
    { label: "workbox-2", detail: "bbbb2222" },
  ])
})

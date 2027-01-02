// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act, useEffect, useLayoutEffect, useRef, useState } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type KernelsState, type Navigator } from "@chariox/terminal-domain"
import { DataProvider } from "../data/data-context.js"
import { MachineTree } from "./machine-tree.js"
import type { MachineRow } from "./machine-rows.js"
import { machineTree, TreeOrder, type MachineNode } from "./process-tree.js"
import { runMachinesTabCommand, sendMachineCommand, useMachineCommands, type MachineCommand, type MachinesTab } from "./machine-commands.js"

const node = (id: string, kind: MachineNode["kind"], label: string, children: readonly MachineNode[] = []): MachineNode =>
  ({ id, kind, label, state: "Connected", rows: [], children, ...(kind === "kernel" ? { kernelId: id as never } : {}) })
const machine = (id: string, name: string, children: readonly MachineNode[]): MachineRow =>
  ({ id, name, node: node(`node:${id}`, "machine", name, children), actions: [] }) as unknown as MachineRow
const studio = machine("m-studio", "Studio", [node("k-studio", "kernel", "Studio", [node("room-1", "room", "Deploy", [node("p-1", "process", "pnpm lint")])])])
const twins = [machine("m-a", "Twin", [node("k-a", "kernel", "Kernel A")]), machine("m-b", "Twin", [node("k-b", "kernel", "Kernel B")])]

function Table({ hidden = false, offline = true, more = [] }: { readonly hidden?: boolean; readonly offline?: boolean; readonly more?: readonly MachineRow[] }) {
  return <div role="tabpanel" hidden={hidden}><MachineTree rows={[studio, ...twins, machine("m-empty", "Empty", []), ...more]} machines={[]}
    offline={offline ? [{ machineId: "m-old", name: "Old laptop", lastSeenMs: 0 }] : []} kernels={{ order: [], byId: {} } as unknown as KernelsState}
    navigator={{} as Navigator} busy={new Set()} onAction={() => {}} onRemove={() => {}} onRemoveKernel={() => {}} notify={() => {}}/></div>
}
/** The table of a busy computer: its tab shows already, the table itself comes later. */
function LateTable() {
  const [there, setThere] = useState(false)
  useEffect(() => { const timer = setTimeout(() => setThere(true), 120); return () => clearTimeout(timer) }, [])
  return there ? <Table/> : null
}
/** A window with configurable tabs, whose table is there only on the Machines tab; `asks` keeps the tab as a confirmation dialog does. */
function Window({ asks = false, phone = false, late = false, tabs = ["machines", "images"], tabLabels, initialTab = "images" }: {
  readonly asks?: boolean
  readonly phone?: boolean
  readonly late?: boolean
  readonly tabs?: readonly MachinesTab[]
  readonly tabLabels?: Readonly<Record<string, string>>
  readonly initialTab?: MachinesTab
}) {
  const root = useRef<HTMLDivElement>(null)
  const [tab, setTab] = useState<MachinesTab>(initialTab)
  useMachineCommands(root, envelope => runMachinesTabCommand(envelope, root.current!.ownerDocument, {
    tabs,
    ...(tabLabels ? { tabLabels } : {}),
    shown: () => root.current!.dataset.tab as MachinesTab,
    select: next => { if (!asks) setTab(next) },
  }))
  return <div ref={root} data-tab={tab}>{late ? tab === "machines" && <LateTable/> : (phone || tab === "machines") && <Table hidden={tab !== "machines"}/>}</div>
}

async function show(t: TestContext, view: React.ReactNode) {
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  const close = async () => { await act(async () => root.unmount()); host.remove() }
  t.after(close)
  await act(async () => root.render(<DataProvider store={createDataStore({ principal: "person", persistence: null })}>{view}</DataProvider>))
  const waitFor = async (predicate: () => boolean, label: string, timeoutMs = 2000) => {
    const deadline = Date.now() + timeoutMs
    while (!predicate()) {
      if (Date.now() >= deadline) throw new Error(`Timed out waiting for ${label}`)
      await new Promise(resolve => setTimeout(resolve, 10))
    }
  }
  // A command sets state outside act, so React redraws in a later task. A microtask would still read the old table.
  const flush = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 0)); await new Promise(resolve => setImmediate(resolve)) })
  return {
    host,
    close,
    waitFor,
    view: async (command: Omit<Extract<MachineCommand, { kind: "view" }>, "kind">, until?: () => boolean, label?: string) => {
      // Not inside act: the command itself waits until the tab it chose is on screen.
      const result = await sendMachineCommand(document, { kind: "view", ...command })
      if (until) await waitFor(until, label ?? JSON.stringify(command))
      else await flush()
      return result
    },
    shown: () => [...host.querySelectorAll("tr[data-node-id]")].map(row => row.getAttribute("data-node-id")),
  }
}
const code = (result: Awaited<ReturnType<typeof sendMachineCommand>>) => result.ok ? "ok" : result.code

test("an agent expands, collapses and toggles a machine by name or id", async t => {
  const table = await show(t, <Table/>)
  assert.deepEqual(table.shown(), ["node:m-studio", "node:m-a", "node:m-b", "node:m-empty"])
  assert.deepEqual(await table.view({ expand: " studio " }, () => table.shown().includes("p-1"), "Studio expanded"), { ok: true, detail: { expand: "Studio" } })
  assert.deepEqual(table.shown().slice(0, 4), ["node:m-studio", "k-studio", "room-1", "p-1"], "a name shared with its kernel means the machine")
  await table.view({ expand: "m-studio" })
  assert.ok(table.shown().includes("k-studio"), "expanding again keeps it open")
  assert.deepEqual(await table.view({ collapse: "m-studio" }, () => !table.shown().includes("k-studio"), "m-studio collapsed"), { ok: true, detail: { collapse: "Studio" } })
  assert.ok(!table.shown().includes("k-studio"))
  await table.view({ toggle: "Studio" }, () => table.shown().includes("k-studio"), "Studio toggled open")
  assert.ok(table.shown().includes("k-studio"))
})

test("a row inside a machine collapses alone, and expanding it opens every row above it", async t => {
  const table = await show(t, <Table/>)
  await table.view({ expand: "Studio" }, () => table.shown().includes("p-1"), "Studio expanded")
  assert.deepEqual(await table.view({ collapse: "Deploy" }, () => !table.shown().includes("p-1"), "Deploy collapsed"), { ok: true, detail: { collapse: "Deploy" } })
  assert.ok(table.shown().includes("room-1") && !table.shown().includes("p-1"))
  await table.view({ collapse: "k-studio" }, () => !table.shown().includes("room-1"), "k-studio collapsed")
  await table.view({ collapse: "m-studio" }, () => !table.shown().includes("k-studio"), "m-studio collapsed")
  await table.view({ expand: "Deploy" }, () => table.shown().includes("p-1"), "Deploy expanded")
  assert.deepEqual(table.shown().slice(0, 4), ["node:m-studio", "k-studio", "room-1", "p-1"])
})

test("the Offline group and the disk order follow the same command", async t => {
  const table = await show(t, <Table/>)
  assert.deepEqual(
    await table.view(
      { expand: "offline", sortByDisk: true },
      () => table.host.querySelector("[data-offline-machine='m-old']") !== null && table.host.querySelector("th[aria-sort='descending']") !== null,
      "Offline expanded and sorted by disk",
    ),
    { ok: true, detail: { expand: "Offline", sort_by_disk: true } },
  )
  assert.ok(table.host.querySelector("[data-offline-machine='m-old']"))
  assert.equal(table.host.querySelector("th[aria-sort='descending']")?.textContent?.trim().startsWith("Disk"), true)
  await table.view({ sortByDisk: false }, () => table.host.querySelector("th[aria-sort='descending']") === null, "disk sort cleared")
  assert.equal(table.host.querySelector("th[aria-sort='descending']"), null)
})

test("a row that is not there, is not alone or holds nothing is refused with the reason", async t => {
  const table = await show(t, <Table offline={false}/>)
  assert.equal(code(await table.view({ expand: "Nowhere" })), "node_not_found")
  const twin = await table.view({ expand: "Twin" })
  assert.ok(!twin.ok && twin.code === "node_ambiguous" && /m-a, m-b/.test(twin.message))
  assert.equal(code(await table.view({ expand: "Empty" })), "nothing_to_expand")
  assert.equal(code(await table.view({ expand: "offline" })), "offline_empty")
  assert.deepEqual(table.shown(), ["node:m-studio", "node:m-a", "node:m-b", "node:m-empty"], "a refusal changes nothing")
})

test("equal names on different machines or branches are refused at every depth, and an id still works", async t => {
  const other = machine("m-other", "Other", [
    node("k-other", "kernel", "Studio", [node("room-2", "room", "Notes", [node("a-1", "owner", "Ada", [node("p-2", "process", "vim")])])]),
    node("k-ada", "kernel", "Ada", [node("room-3", "room", "Empty")]),
  ])
  const table = await show(t, <Table more={[other]}/>)
  await table.view({ expand: "m-studio" }, () => table.shown().includes("k-studio"), "m-studio expanded")
  await table.view({ expand: "m-other" }, () => table.shown().includes("room-2"), "m-other expanded")
  const before = table.shown()
  const refused = async (name: string) => { const result = await table.view({ collapse: name }); assert.ok(!result.ok && result.code === "node_ambiguous", name); return result.message }
  assert.match(await refused("Studio"), /^2 rows .*: m-studio, k-other\.$/, "a machine and another machine's kernel")
  assert.match(await refused("Ada"), /^2 rows .*: a-1, k-ada\.$/, "a kernel and an agent on another branch")
  assert.match(await refused("Empty"), /^2 rows .*: m-empty, room-3\.$/, "a machine and another machine's Room")
  assert.deepEqual(table.shown(), before, "a refusal changes nothing")
  assert.deepEqual(await table.view({ collapse: "k-other" }, () => !table.shown().includes("room-2"), "k-other collapsed"), { ok: true, detail: { collapse: "Studio" } })
  assert.ok(table.shown().includes("k-studio") && !table.shown().includes("room-2"))
})

for (const phone of [false, true]) test(`a tab and a row in one command: the tab first, then the row once (${phone ? "table kept hidden" : "table not there"})`, async t => {
  const machines = await show(t, <Window phone={phone}/>)
  assert.equal(code(await machines.view({ toggle: "Studio" })), "machine_list_hidden")
  assert.deepEqual(await machines.view({ tab: "machines", toggle: "Studio" }, () => machines.shown().includes("k-studio"), "Machines tab and Studio toggled"), { ok: true, detail: { tab: "machines", toggle: "Studio" } })
  assert.ok(machines.shown().includes("k-studio"))
  assert.equal(code(await machines.view({ tab: "machines", expand: "Nowhere" })), "node_not_found")
  assert.equal(code(await machines.view({ tab: "images", expand: "Studio" })), "invalid_input")
  assert.deepEqual(await machines.view({ tab: "images" }, () => machines.host.querySelector("[data-tab='images']") !== null, "Images tab shown"), { ok: true, detail: { tab: "images" } })
})

test("the machine table takes a command from the moment its tab shows", async t => {
  const machines = await show(t, <Window/>)
  const frame = machines.host.querySelector("[data-tab]")!
  // A mutation is reported right after React put the tab on screen, before the effects that run later.
  const first = new Promise<Awaited<ReturnType<typeof sendMachineCommand>>>(resolve => {
    const observer = new window.MutationObserver(() => { observer.disconnect(); resolve(sendMachineCommand(document, { kind: "view", expand: "Studio" })) })
    observer.observe(frame, { attributes: true, attributeFilter: ["data-tab"] })
    t.after(() => observer.disconnect())
  })
  await sendMachineCommand(document, { kind: "view", tab: "machines" })
  assert.deepEqual(await first, { ok: true, detail: { expand: "Studio" } })
  await machines.waitFor(() => machines.shown().includes("k-studio"), "Studio expanded")
})

test("the table answers a command from the moment it is on screen", async t => {
  let sent: ReturnType<typeof sendMachineCommand> | undefined
  function Opened() {
    useLayoutEffect(() => { sent ??= sendMachineCommand(document, { kind: "view", toggle: "Studio" }) }, [])
    return <Table/>
  }
  const table = await show(t, <Opened/>)
  assert.deepEqual(await sent, { ok: true, detail: { toggle: "Studio" } })
  await new Promise(resolve => setTimeout(resolve, 20))
  assert.ok(table.shown().includes("k-studio"))
})

test("a table that comes later than its tab still gets the command, and only once", async t => {
  const machines = await show(t, <Window late/>)
  assert.deepEqual(await machines.view({ tab: "machines", toggle: "Studio" }, () => machines.shown().includes("k-studio"), "Studio toggled once"), { ok: true, detail: { tab: "machines", toggle: "Studio" } })
  assert.ok(machines.shown().includes("k-studio"), "a second toggle would have closed the row again")
})

test("on a phone a row opens as its own page, and switching to Images or a host tab closes it", async t => {
  const media = window.matchMedia
  Object.assign(window, { matchMedia: () => ({ matches: true, addEventListener: () => {}, removeEventListener: () => {} }) })
  t.after(() => { Object.assign(window, { matchMedia: media }) })
  const phone = await show(t, <Window phone tabs={["machines", "images", "rent"]}/>)
  const pages = () => [...document.querySelectorAll(".phone-machine-detail")].map(page => page.querySelector("strong")?.textContent)
  assert.deepEqual(await phone.view({ tab: "machines", expand: "Deploy" }, () => pages().length === 3, "Deploy detail pages opened"), { ok: true, detail: { tab: "machines", expand: "Deploy" } })
  assert.deepEqual(pages(), ["Studio", "Studio", "Deploy"])
  await phone.view({ collapse: "Deploy" }, () => pages().length === 2, "Deploy detail page collapsed")
  assert.deepEqual(pages(), ["Studio", "Studio"])
  await phone.view({ tab: "images" }, () => pages().length === 0, "Images tab closed detail pages")
  assert.deepEqual(pages(), [])
  await phone.view({ tab: "machines", expand: "Deploy" }, () => pages().length === 3, "Deploy detail pages reopened")
  await phone.view({ tab: "rent" }, () => pages().length === 0, "host tab closed detail pages")
  assert.deepEqual(pages(), [])
})

for (const refusal of [
  { name: "a tab the window does not have", command: { tab: "rent" }, tabs: ["machines", "images"], code: "tab_unavailable" },
  { name: "a row on another tab", command: { tab: "rent", expand: "Studio" }, tabs: ["machines", "images", "rent"], code: "invalid_input" },
]) test(`on a phone a refused switch (${refusal.name}) leaves the open machine page where it is`, async t => {
  const media = window.matchMedia
  Object.assign(window, { matchMedia: () => ({ matches: true, addEventListener: () => {}, removeEventListener: () => {} }) })
  t.after(() => { Object.assign(window, { matchMedia: media }) })
  const phone = await show(t, <Window phone tabs={refusal.tabs} initialTab="machines"/>)
  const pages = () => [...document.querySelectorAll(".phone-machine-detail")].map(page => page.querySelector("strong")?.textContent)
  await phone.view({ expand: "Deploy" }, () => pages().length === 3, "Deploy detail pages opened")
  assert.equal(code(await phone.view(refusal.command)), refusal.code)
  assert.deepEqual(pages(), ["Studio", "Studio", "Deploy"])
  // The same open page still closes for a switch the window takes.
  await phone.view({ tab: "images" }, () => pages().length === 0, "Images tab closed detail pages")
})

test("a tab that waits for a question says so, and no window at all is not applicable", async t => {
  const machines = await show(t, <Window asks/>)
  assert.equal(code(await machines.view({ tab: "machines" })), "tab_not_shown")
  await machines.close()
  assert.equal(code(await machines.view({ tab: "machines" })), "not_applicable")
})

test("row 2970: phone computer detail sheet shows each instance's short kernel id", async t => {
  const media = window.matchMedia
  Object.assign(window, { matchMedia: () => ({ matches: true, addEventListener: () => {}, removeEventListener: () => {} }) })
  t.after(() => { Object.assign(window, { matchMedia: media }) })

  const outline = [
    {
      id: "kernel-55667788",
      name: "round-m3 (7788)",
      machineId: "m-one",
      machineName: "round-m3",
      lastSeenAt: Date.now(),
      heartbeatAt: Date.now(),
      connectivity: { state: "connected", protocol: 1100 },
      connectivityLabel: "Connected",
      machinePresence: "online",
      availability: { machineUp: true, shown: true, listed: true },
      roomList: { state: "ready" },
      unreadAgentCount: 0,
      projects: [],
    },
    {
      id: "kernel-11223344",
      name: "round-m3 (3344)",
      machineId: "m-one",
      machineName: "round-m3",
      lastSeenAt: Date.now(),
      heartbeatAt: Date.now(),
      connectivity: { state: "connected", protocol: 1100 },
      connectivityLabel: "Connected",
      machinePresence: "online",
      availability: { machineUp: true, shown: true, listed: true },
      roomList: { state: "ready" },
      unreadAgentCount: 0,
      projects: [],
    },
  ] as unknown as Parameters<typeof machineTree>[0]
  const kernels = {
    order: ["kernel-55667788", "kernel-11223344"],
    byId: {
      "kernel-55667788": { id: "kernel-55667788", machineId: "m-one" },
      "kernel-11223344": { id: "kernel-11223344", machineId: "m-one" },
    },
  } as unknown as KernelsState
  const nodes = machineTree(outline, kernels, {}, new Map(), {}, new TreeOrder())
  const rows: MachineRow[] = nodes.map(item => ({ id: item.id, name: item.label, node: item, actions: [] }))

  const view = await show(t, <MachineTree rows={rows} machines={nodes} offline={[]} kernels={kernels}
    navigator={{} as Navigator} busy={new Set()} onAction={() => {}} onRemove={() => {}} onRemoveKernel={() => {}} notify={() => {}} />)

  const open = view.host.querySelector<HTMLButtonElement>("[data-phone-machine-open]")
  assert.ok(open, "computer row button must render on phone")
  await act(async () => { open.click() })
  const sheet = document.querySelector(".phone-machine-detail")
  assert.ok(sheet, "phone computer detail sheet must open")
  const childRows = [...sheet.querySelectorAll("button.nav-row")].map(button => ({
    label: button.querySelector("span")?.textContent ?? button.textContent ?? "",
    detail: button.querySelector("small")?.textContent ?? "",
  }))
  assert.deepEqual(childRows, [
    { label: "round-m3 (7788)", detail: "55667788" },
    { label: "round-m3 (3344)", detail: "11223344" },
  ])
})

test("row 2346: single-kernel machine row in Machines uses its disambiguated display name when colliding with another computer's renamed kernel", () => {
  const outline = [
    {
      id: "kernel-aaaa1111",
      name: "Cloud 10 (1111)",
      machineId: "m-boat",
      machineName: "Cloud 10",
      lastSeenAt: Date.now(),
      heartbeatAt: Date.now(),
      connectivity: { state: "connected", protocol: 1100 },
      connectivityLabel: "Connected",
      machinePresence: "online",
      availability: { machineUp: true, shown: true, listed: true },
      roomList: { state: "ready" },
      unreadAgentCount: 0,
      projects: [],
    },
    {
      id: "kernel-bbbb2222",
      name: "workbox",
      machineId: "m-workbox",
      machineName: "workbox",
      lastSeenAt: Date.now(),
      heartbeatAt: Date.now(),
      connectivity: { state: "connected", protocol: 1100 },
      connectivityLabel: "Connected",
      machinePresence: "online",
      availability: { machineUp: true, shown: true, listed: true },
      roomList: { state: "ready" },
      unreadAgentCount: 0,
      projects: [],
    },
    {
      id: "kernel-cccc3333",
      name: "Cloud 10 (3333)",
      machineId: "m-workbox",
      machineName: "workbox",
      lastSeenAt: Date.now(),
      heartbeatAt: Date.now(),
      connectivity: { state: "connected", protocol: 1100 },
      connectivityLabel: "Connected",
      machinePresence: "online",
      availability: { machineUp: true, shown: true, listed: true },
      roomList: { state: "ready" },
      unreadAgentCount: 0,
      projects: [],
    },
  ] as unknown as Parameters<typeof machineTree>[0]
  const kernels = {
    order: ["kernel-aaaa1111", "kernel-bbbb2222", "kernel-cccc3333"],
    byId: {
      "kernel-aaaa1111": { id: "kernel-aaaa1111", machineId: "m-boat" },
      "kernel-bbbb2222": { id: "kernel-bbbb2222", machineId: "m-workbox" },
      "kernel-cccc3333": { id: "kernel-cccc3333", machineId: "m-workbox" },
    },
  } as unknown as KernelsState
  const nodes = machineTree(outline, kernels, {}, new Map(), {}, new TreeOrder())
  const boat = nodes.find(item => item.children.some(child => child.kernelId === "kernel-aaaa1111"))
  const workbox = nodes.find(item => item.children.some(child => child.kernelId === "kernel-cccc3333"))
  assert.equal(boat?.label, "Cloud 10 (1111)")
  assert.equal(workbox?.label, "workbox")
  assert.deepEqual(workbox?.children.map(child => child.label), ["workbox", "Cloud 10 (3333)"])
})

test("a host-contributed tab (such as rent) opens, refuses table-only actions, and switches back", async t => {
  const machines = await show(t, <Window tabs={["machines", "images", "rent"]} tabLabels={{ rent: "Rent a machine" }} initialTab="machines"/>)
  assert.deepEqual(
    await machines.view({ tab: "rent" }, () => machines.host.querySelector("[data-tab='rent']") !== null, "Rent tab shown"),
    { ok: true, detail: { tab: "rent" } },
  )
  const bad = await machines.view({ tab: "rent", expand: "Studio" })
  assert.ok(!bad.ok && bad.code === "invalid_input" && /Rent a machine/.test(bad.message), "table-only actions refuse non-Machines tabs with their label")
  assert.deepEqual(
    await machines.view({ tab: "images" }, () => machines.host.querySelector("[data-tab='images']") !== null, "Images tab shown"),
    { ok: true, detail: { tab: "images" } },
  )
})

test("a plain Machines window without host-contributed tabs refuses rent in clear words", async t => {
  const machines = await show(t, <Window tabs={["machines"]} initialTab="machines"/>)
  const refused = await machines.view({ tab: "rent" })
  assert.ok(!refused.ok && refused.code === "tab_unavailable", "plain OSS window refuses rent as tab_unavailable")
  assert.match(refused.message, /no rent tab/i)
  assert.match(refused.message, /available: machines/i)
  assert.equal(machines.host.querySelector("[data-tab]")?.getAttribute("data-tab"), "machines")
})

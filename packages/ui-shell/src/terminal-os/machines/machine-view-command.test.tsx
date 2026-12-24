// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act, useEffect, useRef, useState } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type KernelsState, type Navigator } from "@chariox/terminal-domain"
import { DataProvider } from "../data/data-context.js"
import { MachineTree } from "./machine-tree.js"
import type { MachineRow } from "./machine-rows.js"
import type { MachineNode } from "./process-tree.js"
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
/** A window with two tabs, whose table is there only on the Machines tab; `asks` keeps the tab as Rent's question does. */
function Window({ asks = false, phone = false, late = false }: { readonly asks?: boolean; readonly phone?: boolean; readonly late?: boolean }) {
  const root = useRef<HTMLDivElement>(null)
  const [tab, setTab] = useState<MachinesTab>("images")
  useMachineCommands(root, envelope => runMachinesTabCommand(envelope, root.current!.ownerDocument, { tabs: ["machines", "images"], shown: () => root.current!.dataset.tab as MachinesTab, select: next => { if (!asks) setTab(next) } }))
  return <div ref={root} data-tab={tab}>{late ? tab === "machines" && <LateTable/> : (phone || tab === "machines") && <Table hidden={tab !== "machines"}/>}</div>
}

/** `drawn` ends once React has drawn every change that was asked for before it, however busy the computer is. */
function Drawn({ register }: { readonly register: (drawn: () => Promise<void>) => void }) {
  const [turn, setTurn] = useState(0)
  const waiting = useRef<(() => void)[]>([])
  useEffect(() => { for (const done of waiting.current.splice(0)) done() }, [turn])
  register(() => new Promise(done => { waiting.current.push(done); setTurn(before => before + 1) }))
  return null
}

async function show(t: TestContext, view: React.ReactNode) {
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  let drawn: (() => Promise<void>) | null = null
  const close = async () => { drawn = null; await act(async () => root.unmount()); host.remove() }
  t.after(close)
  await act(async () => root.render(<DataProvider store={createDataStore({ principal: "person", persistence: null })}>{view}<Drawn register={next => { drawn = next }}/></DataProvider>))
  return {
    host,
    close,
    view: async (command: Omit<Extract<MachineCommand, { kind: "view" }>, "kind">) => {
      // Not inside act: the command itself waits until the tab it chose is on screen.
      const result = await sendMachineCommand(document, { kind: "view", ...command })
      // Twice: what was drawn first may ask for one more change, as a row that opens a page does.
      await drawn?.()
      await drawn?.()
      return result
    },
    shown: () => [...host.querySelectorAll("tr[data-node-id]")].map(row => row.getAttribute("data-node-id")),
  }
}
const code = (result: Awaited<ReturnType<typeof sendMachineCommand>>) => result.ok ? "ok" : result.code

test("an agent expands, collapses and toggles a machine by name or id", async t => {
  const table = await show(t, <Table/>)
  assert.deepEqual(table.shown(), ["node:m-studio", "node:m-a", "node:m-b", "node:m-empty"])
  assert.deepEqual(await table.view({ expand: " studio " }), { ok: true, detail: { expand: "Studio" } })
  assert.deepEqual(table.shown().slice(0, 4), ["node:m-studio", "k-studio", "room-1", "p-1"], "a name shared with its kernel means the machine")
  await table.view({ expand: "m-studio" })
  assert.ok(table.shown().includes("k-studio"), "expanding again keeps it open")
  assert.deepEqual(await table.view({ collapse: "m-studio" }), { ok: true, detail: { collapse: "Studio" } })
  assert.ok(!table.shown().includes("k-studio"))
  await table.view({ toggle: "Studio" })
  assert.ok(table.shown().includes("k-studio"))
})

test("a row inside a machine collapses alone, and expanding it opens every row above it", async t => {
  const table = await show(t, <Table/>)
  await table.view({ expand: "Studio" })
  assert.deepEqual(await table.view({ collapse: "Deploy" }), { ok: true, detail: { collapse: "Deploy" } })
  assert.ok(table.shown().includes("room-1") && !table.shown().includes("p-1"))
  await table.view({ collapse: "k-studio" })
  await table.view({ collapse: "m-studio" })
  await table.view({ expand: "Deploy" })
  assert.deepEqual(table.shown().slice(0, 4), ["node:m-studio", "k-studio", "room-1", "p-1"])
})

test("the Offline group and the disk order follow the same command", async t => {
  const table = await show(t, <Table/>)
  assert.deepEqual(await table.view({ expand: "offline", sortByDisk: true }), { ok: true, detail: { expand: "Offline", sort_by_disk: true } })
  assert.ok(table.host.querySelector("[data-offline-machine='m-old']"))
  assert.equal(table.host.querySelector("th[aria-sort='descending']")?.textContent?.trim().startsWith("Disk"), true)
  await table.view({ sortByDisk: false })
  assert.ok(table.host.querySelector("th[aria-sort='descending']") === null, "the disk order is gone")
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
  await table.view({ expand: "m-studio" })
  await table.view({ expand: "m-other" })
  const before = table.shown()
  const refused = async (name: string) => { const result = await table.view({ collapse: name }); assert.ok(!result.ok && result.code === "node_ambiguous", name); return result.message }
  assert.match(await refused("Studio"), /^2 rows .*: m-studio, k-other\.$/, "a machine and another machine's kernel")
  assert.match(await refused("Ada"), /^2 rows .*: a-1, k-ada\.$/, "a kernel and an agent on another branch")
  assert.match(await refused("Empty"), /^2 rows .*: m-empty, room-3\.$/, "a machine and another machine's Room")
  assert.deepEqual(table.shown(), before, "a refusal changes nothing")
  assert.deepEqual(await table.view({ collapse: "k-other" }), { ok: true, detail: { collapse: "Studio" } })
  assert.ok(table.shown().includes("k-studio") && !table.shown().includes("room-2"))
})

for (const phone of [false, true]) test(`a tab and a row in one command: the tab first, then the row once (${phone ? "table kept hidden" : "table not there"})`, async t => {
  const machines = await show(t, <Window phone={phone}/>)
  assert.equal(code(await machines.view({ toggle: "Studio" })), "machine_list_hidden")
  assert.deepEqual(await machines.view({ tab: "machines", toggle: "Studio" }), { ok: true, detail: { tab: "machines", toggle: "Studio" } })
  assert.ok(machines.shown().includes("k-studio"))
  assert.equal(code(await machines.view({ tab: "machines", expand: "Nowhere" })), "node_not_found")
  assert.equal(code(await machines.view({ tab: "images", expand: "Studio" })), "invalid_input")
  assert.deepEqual(await machines.view({ tab: "images" }), { ok: true, detail: { tab: "images" } })
})

test("a table that comes later than its tab still gets the command, and only once", async t => {
  const machines = await show(t, <Window late/>)
  assert.deepEqual(await machines.view({ tab: "machines", toggle: "Studio" }), { ok: true, detail: { tab: "machines", toggle: "Studio" } })
  assert.ok(machines.shown().includes("k-studio"), "a second toggle would have closed the row again")
})

test("on a phone a row opens as its own page, and the Images tab closes it", async t => {
  const media = window.matchMedia
  Object.assign(window, { matchMedia: () => ({ matches: true, addEventListener: () => {}, removeEventListener: () => {} }) })
  t.after(() => { Object.assign(window, { matchMedia: media }) })
  const phone = await show(t, <Window phone/>)
  const pages = () => [...document.querySelectorAll(".phone-machine-detail")].map(page => page.querySelector("strong")?.textContent)
  assert.deepEqual(await phone.view({ tab: "machines", expand: "Deploy" }), { ok: true, detail: { tab: "machines", expand: "Deploy" } })
  assert.deepEqual(pages(), ["Studio", "Studio", "Deploy"])
  await phone.view({ collapse: "Deploy" })
  assert.deepEqual(pages(), ["Studio", "Studio"])
  await phone.view({ tab: "images" })
  assert.deepEqual(pages(), [])
})

test("a tab that waits for a question says so, and no window at all is not applicable", async t => {
  const machines = await show(t, <Window asks/>)
  assert.equal(code(await machines.view({ tab: "machines" })), "tab_not_shown")
  await machines.close()
  assert.equal(code(await machines.view({ tab: "machines" })), "not_applicable")
})

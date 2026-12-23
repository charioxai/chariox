// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import type { KernelId, Navigator, OutlineKernel } from "@chariox/terminal-domain"
import type { AppInstallationRecord } from "@chariox/terminal-domain/dist/data/app-dev-mode-resource.js"
import { askInstalledApp } from "./installed-app-check.js"
import type { InboxEntry } from "./data/use-person-inbox.js"
import type { MachineAppEntry } from "./machine-apps.js"
import { useNotificationAppOpener } from "./notification-app-opener.js"
import { openInboxTarget } from "./notification-center/open-inbox-target.js"

const machine = "machine-1" as KernelId
const kernels = [{ id: machine, name: "Home server" }] as unknown as readonly OutlineKernel[]
const notes: MachineAppEntry = { key: "app:machine-1:inst-notes", kernelId: machine, kernelName: "Home server", installationId: "inst-notes", appId: "com.example.notes", name: "Notes", icon: null }

type Origin = { readonly appId: string; readonly appName: string | null; readonly target?: boolean }
const notice = ({ appId, appName, target }: Origin) => ({
  kernel: kernels[0],
  card: {
    kind: "notice", cardId: "card-1", roomId: "",
    notice: { agentId: "app-notify:inst-old", action: null, read: false },
    origin: { kind: "app", label: appName ?? appId, appId, appName, itemTarget: target ? { kind: "open_app", kernelId: machine, appId, itemId: "item-1", itemData: null } : null },
  },
}) as unknown as InboxEntry

const installed = (installationId: string, appId: string, more: Partial<AppInstallationRecord> = {}): AppInstallationRecord => ({ installationId, appId, hasView: true, hasActiveRelease: true, dataKept: false, ...more })
const onlyNotes = [installed("inst-notes", "com.example.notes")]

/** A machine whose page remembers `remembered` and which answers `answer` a moment later, `atOnce` when another view already follows the list, or never. */
function machineWith(answer: readonly AppInstallationRecord[] | null, remembered: readonly AppInstallationRecord[] | null = null, atOnce = false) {
  const seen = { asked: 0, stopped: 0 }
  const watchKernelResource = ((_kernel: KernelId, _resource: unknown, _params: unknown, _feed: unknown, show: (list: readonly AppInstallationRecord[]) => void) => {
    seen.asked += 1
    if (remembered) show(remembered)
    if (answer && atOnce) show(answer)
    const timer = answer && !atOnce ? setTimeout(() => { show(answer) }, 5) : null
    return () => { seen.stopped += 1; if (timer) clearTimeout(timer) }
  }) as unknown as Navigator["watchKernelResource"]
  const data = { view: () => remembered ? { state: "data", data: remembered, fresh: false } : { state: "never-loaded" } } as unknown as NonNullable<Navigator["data"]>
  return { seen, navigator: { watchKernelResource, data } }
}

async function tap(entry: InboxEntry, { answer = onlyNotes, remembered = null }: { readonly answer?: readonly AppInstallationRecord[]; readonly remembered?: readonly AppInstallationRecord[] | null } = {}) {
  const dom = new JSDOM("<!doctype html><html><body><div id='root'></div></body></html>", { url: "https://chariox.test/" })
  const names = ["window", "document", "HTMLElement", "Node", "Event", "IS_REACT_ACT_ENVIRONMENT"] as const
  const globals = globalThis as Record<string, unknown>, previous = names.map(name => [name, globals[name]] as const)
  Object.assign(globals, { window: dom.window, document: dom.window.document, HTMLElement: dom.window.HTMLElement, Node: dom.window.Node, Event: dom.window.Event, IS_REACT_ACT_ENVIRONMENT: true })
  const said: string[] = [], opened: string[] = [], { navigator, seen } = machineWith(answer, remembered)
  const root = createRoot(dom.window.document.getElementById("root")!)
  let open: ReturnType<typeof useNotificationAppOpener> | null = null
  function Probe() {
    open = useNotificationAppOpener(navigator, [notes], kernels, (_kernel, installationId, name) => { opened.push(`${installationId} ${name}`) }, message => { said.push(message) })
    return null
  }
  try {
    act(() => { root.render(<Probe />) })
    const result = openInboxTarget(entry, { openRoom: () => {}, openApp: open! })
    for (let i = 0; i < 200 && !result && said.length === 0; i++) await new Promise(done => setTimeout(done, 5))
    return { result, said, opened, seen }
  } finally {
    act(() => root.unmount())
    Object.assign(globals, Object.fromEntries(previous))
    dom.window.close()
  }
}

test("a notice of a removed App names the App and its machine, never an internal id", async () => {
  for (const target of [true, false]) {
    const { result, said, opened, seen } = await tap(notice({ appId: "com.example.old", appName: "Old App", target }))
    assert.equal(result, false)
    assert.deepEqual(opened, [])
    assert.deepEqual(said, ["Old App is no longer installed on Home server."])
    assert.deepEqual(seen, { asked: 1, stopped: 1 })
  }
  assert.deepEqual((await tap(notice({ appId: "install:inst-old", appName: "Old App" }))).said, ["Old App is no longer installed on Home server."])
  const kept = [installed("inst-old", "com.example.old", { hasActiveRelease: false, dataKept: true })]
  assert.deepEqual((await tap(notice({ appId: "com.example.old", appName: "Old App" }), { answer: kept })).said, ["Old App is no longer installed on Home server."])
})

test("a notice that only knows an internal id of its removed App shows no id", async () => {
  for (const origin of [
    { appId: "com.example.old", appName: "com.example.old" },
    { appId: "com.example.old", appName: null },
    { appId: "install:inst-8f2c", appName: "8f2c" },
    { appId: "install:inst-8f2c", appName: "com.example.old" },
  ]) assert.deepEqual((await tap(notice(origin))).said, ["This App is no longer installed on Home server."])
})

test("an installed App without a window is not called removed", async () => {
  const answer = [...onlyNotes, installed("inst-watcher", "com.example.watcher", { hasView: false })]
  for (const appId of ["com.example.watcher", "install:inst-watcher"]) {
    const { result, said } = await tap(notice({ appId, appName: "Watcher" }), { answer })
    assert.equal(result, false)
    assert.deepEqual(said, ["Watcher has no window to open. It is installed on Home server."])
  }
})

test("a remembered App list does not decide: the machine's answer does", async () => {
  const withOld = [...onlyNotes, installed("inst-old", "com.example.old")]
  const { said } = await tap(notice({ appId: "com.example.old", appName: "Old App" }), { remembered: onlyNotes, answer: withOld })
  assert.deepEqual(said, ["The Apps on Home server have not loaded yet. Try again in a moment."])
  assert.deepEqual((await tap(notice({ appId: "com.example.old", appName: "Old App" }), { remembered: withOld })).said, ["Old App is no longer installed on Home server."])
})

test("the current list that another view already follows counts at once, with or without a remembered copy", async () => {
  for (const remembered of [null, [...onlyNotes, installed("inst-old", "com.example.old")]]) {
    const { navigator, seen } = machineWith(onlyNotes, remembered, true)
    assert.equal(await askInstalledApp(navigator, machine, "com.example.old", 200), "removed")
    assert.deepEqual(seen, { asked: 1, stopped: 1 })
  }
})

test("a machine that does not answer leaves it open whether the App is gone", async () => {
  const { navigator, seen } = machineWith(null, onlyNotes)
  assert.equal(await askInstalledApp(navigator, machine, "com.example.old", 20), "unknown")
  assert.deepEqual(seen, { asked: 1, stopped: 1 })
})

test("a notice of an installed App still opens it", async () => {
  const { result, said, opened, seen } = await tap(notice({ appId: "com.example.notes", appName: "Notes", target: true }))
  assert.equal(result, true)
  assert.deepEqual(said, [])
  assert.deepEqual(opened, ["inst-notes Notes"])
  assert.equal(seen.asked, 0)
})

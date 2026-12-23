// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { createDataStore, desktopAppsResource, type KernelId, type OutlineKernel } from "@chariox/terminal-domain"
import { DataProvider } from "./data/data-context.js"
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

function tap(entry: InboxEntry, { apps = [notes], listRead = true }: { readonly apps?: readonly MachineAppEntry[]; readonly listRead?: boolean } = {}) {
  const dom = new JSDOM("<!doctype html><html><body><div id='root'></div></body></html>", { url: "https://chariox.test/" })
  const names = ["window", "document", "HTMLElement", "Node", "Event", "IS_REACT_ACT_ENVIRONMENT"] as const
  const globals = globalThis as Record<string, unknown>, previous = names.map(name => [name, globals[name]] as const)
  Object.assign(globals, { window: dom.window, document: dom.window.document, HTMLElement: dom.window.HTMLElement, Node: dom.window.Node, Event: dom.window.Event, IS_REACT_ACT_ENVIRONMENT: true })
  const store = createDataStore({ principal: "person-1", persistence: null })
  const said: string[] = [], opened: string[] = []
  const root = createRoot(dom.window.document.getElementById("root")!)
  let open: ReturnType<typeof useNotificationAppOpener> | null = null
  function Probe() {
    open = useNotificationAppOpener(apps, kernels, (_kernel, installationId, name) => { opened.push(`${installationId} ${name}`) }, message => { said.push(message) })
    return null
  }
  try {
    if (listRead) store.put(desktopAppsResource, machine, undefined, [])
    act(() => { root.render(<DataProvider store={store}><Probe /></DataProvider>) })
    const result = openInboxTarget(entry, { openRoom: () => {}, openApp: open! })
    return { result, said, opened }
  } finally {
    act(() => root.unmount())
    Object.assign(globals, Object.fromEntries(previous))
    dom.window.close()
  }
}

test("a notice of a removed App names the App and its machine, never an internal id", () => {
  for (const target of [true, false]) {
    const { result, said, opened } = tap(notice({ appId: "com.example.old", appName: "Old App", target }))
    assert.equal(result, false)
    assert.deepEqual(opened, [])
    assert.deepEqual(said, ["Old App is no longer installed on Home server."])
  }
  assert.deepEqual(tap(notice({ appId: "install:inst-old", appName: "Old App" })).said, ["Old App is no longer installed on Home server."])
})

test("a notice that only knows an internal id of its removed App shows no id", () => {
  for (const origin of [
    { appId: "com.example.old", appName: "com.example.old" },
    { appId: "com.example.old", appName: null },
    { appId: "install:inst-8f2c", appName: "8f2c" },
    { appId: "install:inst-8f2c", appName: "com.example.old" },
  ]) assert.deepEqual(tap(notice(origin)).said, ["This App is no longer installed on Home server."])
})

test("an App list that has not been read yet is not taken for a removed App", () => {
  const { result, said } = tap(notice({ appId: "com.example.old", appName: "Old App" }), { apps: [], listRead: false })
  assert.equal(result, false)
  assert.deepEqual(said, ["The Apps on Home server have not loaded yet. Try again in a moment."])
  assert.deepEqual(tap(notice({ appId: "com.example.old", appName: "Old App" }), { apps: [] }).said, ["Old App is no longer installed on Home server."])
})

test("a notice of an installed App still opens it", () => {
  const { result, said, opened } = tap(notice({ appId: "com.example.notes", appName: "Notes", target: true }))
  assert.equal(result, true)
  assert.deepEqual(said, [])
  assert.deepEqual(opened, ["inst-notes Notes"])
})

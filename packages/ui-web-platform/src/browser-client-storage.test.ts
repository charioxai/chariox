// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { loadSettingsSection, saveSettingsSection, shellStateStorageKey } from "@chariox/terminal-os-model"
import { clientStorageChoiceKey } from "@chariox/terminal-domain"

import { browserClientStorage } from "./browser-client-storage.js"

const key = clientStorageChoiceKey("chariox.test.ui", ["os", "classic"])

function memoryStorage(): Storage {
  const values = new Map<string, string>()
  return {
    get length() { return values.size },
    clear: () => values.clear(),
    getItem: name => values.get(name) ?? null,
    key: index => [...values.keys()][index] ?? null,
    removeItem: name => { values.delete(name) },
    setItem: (name, value) => { values.set(name, value) },
  }
}

test("browser client storage keeps a value under its key name", () => {
  const storage = memoryStorage()
  const client = browserClientStorage(() => storage)
  assert.equal(client.read(key), undefined)
  assert.deepEqual(client.write(key, "os"), { saved: true })
  assert.equal(storage.getItem("chariox.test.ui"), "os")
  assert.equal(client.read(key), "os")
})

test("stored text the key does not accept reads as absent", () => {
  const storage = memoryStorage()
  storage.setItem("chariox.test.ui", "desktop")
  assert.equal(browserClientStorage(() => storage).read(key), undefined)
})

test("denied storage reads as absent and a write says why it was not saved", () => {
  const denied = () => { throw new DOMException("The operation is insecure.", "SecurityError") }
  const client = browserClientStorage(denied)
  assert.equal(client.read(key), undefined)
  assert.deepEqual(client.write(key, "os"), { saved: false, reason: "The operation is insecure.", unavailable: true })
})


test("U-07 two tabs keep separate Desks across reloads and migrate their browser arrangement once", () => {
  const local = memoryStorage(), firstTab = memoryStorage(), secondTab = memoryStorage()
  const shell = shellStateStorageKey("person")
  local.setItem(shell.name, "legacy arrangement")
  const first = browserClientStorage(() => local, () => firstTab)
  const second = browserClientStorage(() => local, () => secondTab)
  assert.equal(first.read(shell), "legacy arrangement")
  assert.equal(second.read(shell), "legacy arrangement")
  first.write(shell, "first Desk")
  second.write(shell, "second Desk")
  assert.equal(first.read(shell), "first Desk")
  assert.equal(second.read(shell), "second Desk")
  assert.equal(browserClientStorage(() => local, () => firstTab).read(shell), "first Desk")
  first.write(key, "os")
  assert.equal(second.read(key), "os", "preferences remain shared across tabs")
})


test("review Desk persistence seeds a new tab and a browser restart with the latest arrangement", () => {
  const local = memoryStorage(), firstTab = memoryStorage(), secondTab = memoryStorage()
  const shell = shellStateStorageKey("person")
  const first = browserClientStorage(() => local, () => firstTab)
  first.write(shell, "first arrangement")
  const second = browserClientStorage(() => local, () => secondTab)
  assert.equal(second.read(shell), "first arrangement")
  second.write(shell, "second arrangement")
  assert.equal(first.read(shell), "first arrangement", "existing tabs keep their own Desks")
  const restarted = browserClientStorage(() => local, memoryStorage)
  assert.equal(restarted.read(shell), "second arrangement")
})

test("review Desk persistence reports failure when updating the shared seed fails but retains the tab copy", () => {
  const tab = memoryStorage()
  const shell = shellStateStorageKey("person")
  const denied = () => { throw new Error("storage full") }
  const client = browserClientStorage(denied, () => tab)
  assert.deepEqual(client.write(shell, "tab arrangement"), { saved: false, reason: "storage full" })
  assert.equal(client.read(shell), "tab arrangement")
})

test("Settings selections restore independently in two tabs of the same browser", () => {
  const local = memoryStorage(), firstTab = memoryStorage(), secondTab = memoryStorage()
  const first = browserClientStorage(() => local, () => firstTab)
  const second = browserClientStorage(() => local, () => secondTab)
  assert.deepEqual(saveSettingsSection(first, "machines"), { saved: true })
  assert.deepEqual(saveSettingsSection(second, "accounts"), { saved: true })
  assert.equal(loadSettingsSection(browserClientStorage(() => local, () => firstTab)), "machines")
  assert.equal(loadSettingsSection(browserClientStorage(() => local, () => secondTab)), "accounts")
})

test("row 302 a write says the storage is unavailable only when the browser denies it, not when it is full", () => {
  const denied = browserClientStorage(() => { throw new DOMException("The operation is insecure.", "SecurityError") })
  assert.deepEqual(denied.write(key, "os"), { saved: false, reason: "The operation is insecure.", unavailable: true })
  const refusing = memoryStorage()
  refusing.setItem = () => { throw new DOMException("The operation is insecure.", "SecurityError") }
  assert.deepEqual(browserClientStorage(() => refusing).write(key, "os"), { saved: false, reason: "The operation is insecure.", unavailable: true })
  const full = memoryStorage()
  full.setItem = () => { throw new DOMException("The quota has been exceeded.", "QuotaExceededError") }
  assert.deepEqual(browserClientStorage(() => full).write(key, "os"), { saved: false, reason: "The quota has been exceeded." })
})

test("shell state read retains shared local value when tab sessionStorage is full or denied, and write classifies cross-realm SecurityError", () => {
  const local = memoryStorage()
  const shell = shellStateStorageKey("person")
  local.setItem(shell.name, "shared arrangement")

  const fullTab = memoryStorage()
  fullTab.setItem = () => { throw new DOMException("quota exceeded", "QuotaExceededError") }
  assert.equal(browserClientStorage(() => local, () => fullTab).read(shell), "shared arrangement")

  const deniedTab = () => { throw new DOMException("denied", "SecurityError") }
  assert.equal(browserClientStorage(() => local, deniedTab).read(shell), "shared arrangement")

  const crossRealmDenied = browserClientStorage(() => { throw { name: "SecurityError", message: "cross-realm blocked" } })
  assert.deepEqual(crossRealmDenied.write(key, "os"), { saved: false, reason: "cross-realm blocked", unavailable: true })
})

test("row 3107: a key marked perTab is the tab's own across its reload, and only starts a newly opened tab", () => {
  const local = memoryStorage(), firstTab = memoryStorage(), secondTab = memoryStorage(), earlyTab = memoryStorage()
  const own = { ...clientStorageChoiceKey("chariox.test.machine", ["birch", "cedar"]), perTab: true } as const
  const open = (tab: Storage) => browserClientStorage(() => local, () => tab)
  assert.equal(open(earlyTab).read(own), undefined, "nothing was chosen when this tab opened")
  open(firstTab).write(own, "birch")
  assert.equal(open(secondTab).read(own), "birch", "a new tab starts on the one chosen last")
  open(secondTab).write(own, "cedar")
  assert.equal(open(firstTab).read(own), "birch", "the first tab reloads on its own")
  assert.equal(open(secondTab).read(own), "cedar")
  assert.equal(open(memoryStorage()).read(own), "cedar")
  assert.equal(open(earlyTab).read(own), undefined, "a tab that had none does not take another tab's")
  const noTab = browserClientStorage(() => local, () => { throw new DOMException("denied", "SecurityError") })
  assert.equal(noTab.read(own), "cedar", "a browser without tab storage still reads the last one")
})

test("row 3107: a full tab never falls back to its older value, and a failed write changes nothing", () => {
  const local = memoryStorage(), tab = memoryStorage()
  const own = { ...clientStorageChoiceKey("chariox.test.text", ["old", "new"]), perTab: true } as const
  const client = browserClientStorage(() => local, () => tab)
  client.write(own, "old")
  const setItem = tab.setItem
  tab.setItem = () => { throw new DOMException("quota exceeded", "QuotaExceededError") }
  assert.deepEqual(client.write(own, "new"), { saved: true })
  assert.equal(client.read(own), "new")
  tab.setItem = setItem
  client.write(own, "old")
  local.setItem = () => { throw new DOMException("quota exceeded", "QuotaExceededError") }
  assert.deepEqual(client.write(own, "new"), { saved: false, reason: "quota exceeded" })
  assert.equal(client.read(own), "old", "what was not saved is not half saved")
})

/** A page that a tab shows: `leave` is its reload, its close, or the way into the back-forward cache. */
function pageOf(wasDiscarded = false) {
  const listeners = new Map<string, () => void>()
  const page = { document: { wasDiscarded }, addEventListener: (name: string, listener: () => void) => { listeners.set(name, listener) } } as unknown as Pick<Window, "addEventListener" | "document">
  return { page, leave: () => listeners.get("pagehide")!(), back: () => listeners.get("pageshow")!() }
}
/** What the browser does for Duplicate and for a page opened by another: the new tab gets a copy of the tab storage. */
const copyOf = (tab: Storage) => {
  const copy = memoryStorage()
  for (let index = 0; index < tab.length; index += 1) copy.setItem(tab.key(index)!, tab.getItem(tab.key(index)!)!)
  return copy
}

test("row 3107: a value that is the tab's alone outlives its reload, and no other tab and no duplicate reads it", () => {
  const only = { ...clientStorageChoiceKey("chariox.test.only", ["mine"]), perTab: "only" } as const
  const local = memoryStorage(), tab = memoryStorage()
  const open = (storage: Storage, { page } = pageOf()) => browserClientStorage(() => local, () => storage, page)
  const first = pageOf()
  assert.deepEqual(open(tab, first).write(only, "mine"), { saved: true })
  assert.equal(local.length, 0, "nothing of it is shared")
  assert.equal(open(memoryStorage()).read(only), undefined)
  assert.equal(open(copyOf(tab)).read(only), undefined, "a duplicate of an open tab starts without it")

  first.leave()
  // Another Storage object over the same entries: the page that comes after the reload.
  const second = pageOf(), after = copyOf(tab)
  assert.equal(open(after, second).read(only), "mine", "the tab itself has it after the reload")
  assert.equal(open(copyOf(after)).read(only), undefined, "and a duplicate made after the reload does not")
  second.leave(); second.back()
  assert.equal(open(copyOf(after)).read(only), undefined, "a page that came back from the back-forward cache is open again")

  assert.equal(open(copyOf(after), pageOf(true)).read(only), "mine", "a tab the browser discarded to save memory is the same tab")
})

test("row 3107: a tab that cannot be marked as open keeps nothing a duplicate could take for its own", () => {
  const only = { ...clientStorageChoiceKey("chariox.test.only", ["mine"]), perTab: "only" } as const
  const full = memoryStorage()
  full.setItem = () => { throw new DOMException("quota exceeded", "QuotaExceededError") }
  const client = browserClientStorage(() => memoryStorage(), () => full, pageOf().page)
  assert.deepEqual(client.write(only, "mine"), { saved: false, reason: "quota exceeded" })
  assert.equal(client.read(only), undefined)
  const none = browserClientStorage(() => memoryStorage(), () => { throw new DOMException("denied", "SecurityError") }, pageOf().page)
  assert.equal(none.read(only), undefined)
  assert.equal(none.write(only, "mine").saved, false)
})

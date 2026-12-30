// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { loadSettingsSection, saveSettingsSection, shellStateStorageKey } from "@chariox/terminal-os-model"
import { clientStorageChoiceKey, holdUnsentPrompt, recoverUnsentPrompts, readPromptDraft, readUnacceptedPrompt, releaseUnsentPrompt, savePromptDraft } from "@chariox/terminal-domain"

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

test("row 2991: two pages keep their own text on reload and recover both after closing", () => {
  const local = memoryStorage(), firstTab = memoryStorage(), secondTab = memoryStorage()
  const page = (tab = memoryStorage()) => browserClientStorage(() => local, () => tab)
  const first = page(firstTab), second = page(secondTab)
  const save = (client: typeof first, text: string) => assert.ok(savePromptDraft(client, "person", "agent", { text, attachments: [] }).saved)
  const read = (client: typeof first) => readPromptDraft(client, "person", "agent").text
  save(first, "alph")
  assert.equal(read(second), "alph")
  save(second, "alphaw")
  save(first, "alphaz")
  assert.equal(read(page(secondTab)), "alphaw")
  assert.equal(read(page(firstTab)), "alphaz")
  const both = ["alphaw", "alphaz"]
  assert.deepEqual(read(page()).split("\n\n").sort(), both)
  assert.deepEqual(readUnacceptedPrompt(first, "person", "agent").text.split("\n\n").sort(), both)
  assert.equal(readPromptDraft(page(), "other", "agent").text, "")
  const held = { draftId: "agent", sendId: "send", draft: readPromptDraft(first, "person", "agent") }
  assert.ok(holdUnsentPrompt(first, "person", held).saved)
  assert.ok(releaseUnsentPrompt(first, "person", held.sendId).saved)
  assert.equal(read(page()), "alphaw")
})

test("row 2991: a fresh editor replaces only the versions it read, including on simultaneous first edits", () => {
  const local = memoryStorage()
  const page = () => browserClientStorage(() => local, memoryStorage)
  const a = page(), b = page()
  const read = (client: typeof a) => readPromptDraft(client, "person", "target").text
  const save = (client: typeof a, text: string) => assert.ok(savePromptDraft(client, "person", "target", { text, attachments: [] }).saved)
  assert.equal(read(a), "")
  assert.equal(read(b), "")
  save(a, "one")
  save(b, "two")
  const c = page()
  assert.deepEqual(read(c).split("\n\n").sort(), ["one", "two"])
  save(a, "one more")
  save(c, "revised")
  assert.deepEqual(read(page()).split("\n\n").sort(), ["one more", "revised"])
  save(c, "")
  assert.equal(read(page()), "one more")
})

test("row 2991: unsent words at the draft destination survive a page update and a full store", () => {
  const local = memoryStorage(), tab = memoryStorage()
  const target = "chariox.os.v1.prompt:person:target"
  const page = () => browserClientStorage(() => local, () => tab)
  const client = page()
  const draft = { text: "words already here", attachments: [] }
  local.setItem(target, JSON.stringify({ principal: "person", draft, recovery: [] }))
  assert.deepEqual(readPromptDraft(client, "person", "target"), draft)
  local.setItem = () => { throw new DOMException("full", "QuotaExceededError") }
  assert.equal(savePromptDraft(client, "person", "target", { text: "new", attachments: [] }).saved, false)
  assert.deepEqual(readPromptDraft(page(), "person", "target"), draft)
})

test("row 2991: another page's send in flight stays separate when typing begins", () => {
  const local = memoryStorage(), page = () => browserClientStorage(() => local, memoryStorage)
  const a = page(), b = page()
  assert.equal(readPromptDraft(b, "person", "target").text, "")
  const held = { draftId: "target", sendId: "outgoing", draft: { text: "sent", attachments: [] } }
  assert.ok(holdUnsentPrompt(a, "person", held).saved)
  assert.ok(savePromptDraft(b, "person", "target", { text: "keep me", attachments: [] }).saved)
  assert.ok(releaseUnsentPrompt(a, "person", held.sendId).saved)
  assert.equal(readUnacceptedPrompt(page(), "person", "target").text, "keep me")
})

test("row 2991: after closing, show equal and earlier versions once, keeping the longest text", () => {
  const local = memoryStorage(), page = () => browserClientStorage(() => local, memoryStorage)
  const pages = [page(), page(), page(), page()]
  const read = (client: typeof pages[number]) => readPromptDraft(client, "person", "agent").text
  for (const client of pages) assert.equal(read(client), "")
  const words = ["alpha", "alphaw", "alphaw", "alp"]
  pages.forEach((client, i) => assert.ok(savePromptDraft(client, "person", "agent", { text: words[i]!, attachments: [] }).saved))
  assert.deepEqual(pages.map(read), words)
  assert.equal(read(page()), "alphaw")
  assert.equal(readUnacceptedPrompt(pages[0]!, "person", "agent").text, "alphaw")
})

test("row 2991: replacing an inherited draft cannot consume the idle page's copy", async t => {
  const local = memoryStorage(), firstTab = memoryStorage(), secondTab = memoryStorage()
  const held = new Set<string>()
  const locks = {
    request(name: string, options: LockOptions, run: (lock: unknown) => void) {
      if (options.mode === "shared") held.add(name)
      else run(held.has(name) ? null : {})
      return Promise.resolve()
    },
  }
  const original = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { value: { navigator: { locks } }, configurable: true })
  t.after(() => {
    if (original) Object.defineProperty(globalThis, "window", original)
    else Reflect.deleteProperty(globalThis, "window")
  })
  const page = (tab = memoryStorage()) => browserClientStorage(() => local, () => tab)
  const a = page(firstTab), b = page(secondTab)
  const read = (client: typeof a) => readPromptDraft(client, "person", "agent").text
  assert.ok(savePromptDraft(a, "person", "agent", { text: "first unsent", attachments: [] }).saved)
  assert.equal(read(b), "first unsent")
  assert.ok(savePromptDraft(b, "person", "agent", { text: "independent text", attachments: [] }).saved)
  assert.equal(read(page(firstTab)), "first unsent")
  assert.equal(read(page(secondTab)), "independent text")
  held.clear()
  const next = page()
  assert.deepEqual(read(next).split("\n\n").sort(), ["first unsent", "independent text"])
  assert.ok(savePromptDraft(next, "person", "agent", { text: "rewritten", attachments: [] }).saved)
  assert.equal(read(page()), "rewritten")
})

test("row 2991: accepting a send after a second page read its hold clears every copy, also after restart", () => {
  const local = memoryStorage(), firstTab = memoryStorage(), secondTab = memoryStorage()
  const page = (tab = memoryStorage()) => browserClientStorage(() => local, () => tab)
  const a = page(firstTab), b = page(secondTab)
  const entry = { draftId: "target", sendId: "outgoing", draft: { text: "accepted", attachments: [] } }
  assert.ok(holdUnsentPrompt(a, "person", entry).saved)
  assert.equal(readPromptDraft(b, "person", "target").text, "")
  assert.ok(savePromptDraft(b, "person", "target", { text: "keep me", attachments: [] }).saved)
  assert.ok(savePromptDraft(a, "person", "target", { text: "still typing", attachments: [] }).saved)
  assert.ok(releaseUnsentPrompt(a, "person", entry.sendId).saved)
  assert.deepEqual(readUnacceptedPrompt(page(), "person", "target").text.split("\n\n").sort(), ["keep me", "still typing"])
  const rebooted = page(secondTab)
  assert.deepEqual(recoverUnsentPrompts(rebooted, "person"), [])
  assert.equal(readPromptDraft(rebooted, "person", "target").text, "keep me")
  assert.equal(readPromptDraft(page(firstTab), "person", "target").text, "still typing")
})

test("row 2991: settlement from a different page leaves the other send and both pages' later edits intact", () => {
  const local = memoryStorage(), page = () => browserClientStorage(() => local, memoryStorage)
  const a = page(), b = page()
  const entry = (text: string) => ({ draftId: "target", sendId: text, draft: { text, attachments: [] } })
  readPromptDraft(b, "person", "target")
  assert.ok(holdUnsentPrompt(a, "person", entry("first")).saved)
  assert.ok(holdUnsentPrompt(b, "person", entry("second")).saved)
  assert.ok(savePromptDraft(a, "person", "target", entry("new one").draft).saved)
  assert.ok(savePromptDraft(b, "person", "target", entry("new two").draft).saved)
  assert.ok(releaseUnsentPrompt(b, "person", "first").saved)
  assert.deepEqual(readUnacceptedPrompt(page(), "person", "target").text.split("\n\n").sort(), ["new one", "new two", "second"])
  assert.equal(readPromptDraft(a, "person", "target").text, "new one")
  assert.equal(readPromptDraft(b, "person", "target").text, "new two")
})

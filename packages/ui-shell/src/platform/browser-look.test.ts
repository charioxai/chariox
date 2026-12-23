// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { JSDOM } from "jsdom"
import { createDataStore, personDocResource, type KernelId } from "@chariox/terminal-domain"
import { newPersonDocCopy, resolvedPersonDoc, writePersonDoc } from "@chariox/terminal-domain/dist/person-doc/person-doc-copy.js"
import { memoryPersonDocPersistence } from "@chariox/terminal-domain/dist/platform/person-doc-persistence.js"
import { FakePersonDocKernel, fakePersonDocKernels } from "@chariox/terminal-domain/dist/person-doc/fake-person-doc-kernel.testing.js"
import { lookOfDocument } from "@chariox/terminal-os-model/dist/person-look-document.js"
import { builtInLook, lookKit, lookResetStorageName, lookStorageKey, lookStorageName, skinFirstPaintScript, themeColour, type PersonLook } from "@chariox/terminal-os-model"

import { browserLook } from "@chariox/ui-web-platform/browser-look"
import { startPersonDoc } from "@chariox/ui-web-platform/person-doc-start"

const settle = () => new Promise(resolve => setTimeout(resolve, 10))

/** A page as the browser runs it: the boot script in the head, then the look host and the person-doc client over one kernel. */
async function page(options: { readonly platform: string; readonly dark: boolean; readonly stored?: Record<string, string>; readonly before?: (persistence: ReturnType<typeof memoryPersonDocPersistence>) => Promise<void> }) {
  const dom = new JSDOM("<!doctype html><html><head></head><body></body></html>", { url: "https://cloud.test/terminal", runScripts: "outside-only" })
  const { window } = dom
  Object.defineProperty(window.navigator, "platform", { value: options.platform, configurable: true })
  window.matchMedia = ((query: string) => ({ matches: query.includes("dark") && options.dark })) as unknown as typeof window.matchMedia
  for (const [name, value] of Object.entries(options.stored ?? {})) window.localStorage.setItem(name, value)
  window.eval(skinFirstPaintScript())
  const persistence = memoryPersonDocPersistence()
  await options.before?.(persistence)
  const kernel = new FakePersonDocKernel("k1" as KernelId)
  const data = createDataStore({ principal: "person-1", persistence: null })
  const shown: PersonLook[] = []
  let close = () => {}
  const look = browserLook(window as unknown as Window, async (show, preview) => { const client = startPersonDoc({ kernels: fakePersonDocKernels([kernel]).port, data, resource: personDocResource, lookKit, show, preview, store: { persistence } }); close = client.close; return client })
  look.subscribe(next => shown.push(next))
  await settle()
  const press = (init: KeyboardEventInit) => window.document.body.dispatchEvent(new window.KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init }))
  return { window, look, shown, persistence, kernel, press, root: window.document.documentElement, close: () => { close(); window.close() } }
}

/** The person broke their look: a theme of their own is active, and Original carries an override that hides its text. */
const broken = async (persistence: ReturnType<typeof memoryPersonDocPersistence>) => {
  await persistence.update("person-1", () => writePersonDoc(newPersonDocCopy("person-1", "00000000000000aa"), [
    { path: "themes.mine.base", value: "dark" },
    { path: "themes.mine.tokens.global.ink", value: "#000000" },
    { path: "themes.mine.tokens.global.desktop", value: "#000000" },
    { path: "appearance.overrides.original.ink", value: "#ffffeb" },
    { path: "appearance.active", value: "mine" },
  ], 100))
}

for (const { platform, keys, dark, expected } of [
  { platform: "MacIntel", keys: { key: "Backspace", altKey: true, shiftKey: true, metaKey: true }, dark: false, expected: "original" },
  { platform: "Linux x86_64", keys: { key: "Backspace", altKey: true, shiftKey: true }, dark: true, expected: "catppuccin-mocha" },
]) test(`B2 Reset look on ${platform}: the default for the device's mode at once, its overrides cleared in the document, the person's own theme kept`, async () => {
  const shell = await page({ platform, dark, before: broken })
  try {
    assert.equal(shell.look.current().theme, "mine", "the broken look is what the page wears")
    shell.press(keys)
    assert.equal(shell.root.style.getPropertyValue("--skin-page"), themeColour(expected, "desktop"), "the boot paint changed at once")
    assert.equal(shell.look.current().theme, expected, "the shell was told at once")
    await settle()
    const document = (await shell.persistence.read("person-1"))!
    const resolved = lookOfDocument(resolvedPersonDoc(document), lookKit)
    assert.equal(resolved.theme, expected)
    if (expected === "original") assert.deepEqual(resolved, builtInLook("original"), "Original's own override was cleared")
    const last = document.entries.at(-1)!.entry
    assert.equal(last.by, "you")
    const paths = document.entries.slice(5).map(({ entry }) => entry.path).sort()
    assert.deepEqual(paths, expected === "original" ? ["appearance.active", "appearance.overrides.original.ink"] : ["appearance.active"])
    assert.ok(document.entries.some(({ entry }) => entry.path === "themes.mine.base"), "the person's own theme is still there to choose again")
    assert.equal(shell.window.localStorage.getItem(lookResetStorageName), null, "the note to the client is done with")
    assert.equal(lookStorageKey.parse(shell.window.localStorage.getItem(lookStorageName)!)?.theme, expected, "the next first paint wears the default")
    await new Promise(resolve => setTimeout(resolve, 350))
    assert.ok(shell.kernel.held.some(({ entry }) => entry.path === "appearance.active" && entry.op === "set" && entry.value === expected), "the reset goes to the kernels like any edit")
  } finally { shell.close() }
})

test("B2 Reset look pressed before the shell listened is written when the client starts, and an older document never paints over it", async () => {
  const shell = await page({ platform: "MacIntel", dark: false, before: broken, stored: { [lookStorageName]: JSON.stringify({ theme: "original" }), [lookResetStorageName]: "original" } })
  try {
    assert.equal(shell.look.current().theme, "original")
    assert.ok(!shell.shown.some(look => look.theme === "mine"), "the stored document's own theme never came back on screen")
    const document = (await shell.persistence.read("person-1"))!
    assert.equal(document.entries.find(({ entry }) => entry.path === "appearance.active" && entry.op === "set" && entry.value === "original")?.entry.by, "you")
    assert.equal(shell.window.localStorage.getItem(lookResetStorageName), null)
  } finally { shell.close() }
})

test("B2 another tab's look reaches this one through the storage event, without the person-doc client", async () => {
  const shell = await page({ platform: "MacIntel", dark: false })
  try {
    const nord = lookStorageKey.serialize(builtInLook("nord"))
    shell.window.localStorage.setItem(lookStorageName, nord)
    shell.window.dispatchEvent(new shell.window.StorageEvent("storage", { key: lookStorageName, newValue: nord }))
    assert.equal(shell.look.current().theme, "nord")
    assert.equal(shell.shown.at(-1)?.theme, "nord")
  } finally { shell.close() }
})

test("B2-8 an agent's preview on a kernel is painted over the person's look until the kernel ends it or its seconds pass, and never kept", async () => {
  const shell = await page({ platform: "Linux x86_64", dark: false })
  try {
    const accent = () => new Map(shell.look.current().declarations).get("accent")
    const kept = () => lookStorageKey.parse(shell.window.localStorage.getItem(lookStorageName) ?? "")
    assert.equal(accent(), builtInLook("original").declarations.find(([name]) => name === "accent")?.[1])
    shell.kernel.show({ tokens: { accent: "#ff0000", ink: "url(x)" }, seconds: 20, ends_at_ms: Date.now() + 20_000, by: "painter" })
    await settle()
    assert.equal(accent(), "#ff0000", "the preview is painted at once")
    assert.notEqual(new Map(shell.look.current().declarations).get("ink"), "url(x)", "a value not of its token's type is not painted")
    assert.notEqual(new Map(kept()?.declarations).get("accent"), "#ff0000", "the first paint's copy keeps the person's own look")
    assert.equal((await shell.persistence.read("person-1"))?.entries.length ?? 0, 0, "nothing is written to the document")

    // The person picks another theme meanwhile: the preview stays over the new look.
    await shell.look.document().then(document => document.set([{ path: "appearance.active", value: "nord" }]))
    await settle()
    assert.equal(shell.look.current().theme, "nord")
    assert.equal(accent(), "#ff0000")

    shell.kernel.show(null)
    await settle()
    assert.equal(shell.look.current().theme, "nord")
    assert.equal(accent(), builtInLook("nord").declarations.find(([name]) => name === "accent")?.[1], "the kernel ended it: the person's look is back")

    shell.kernel.show({ tokens: { accent: "#00ff00" }, seconds: 1, ends_at_ms: Date.now() + 1_000, by: "painter" })
    await settle()
    assert.equal(accent(), "#00ff00")
    await new Promise(resolve => setTimeout(resolve, 1_100))
    assert.notEqual(accent(), "#00ff00", "its seconds passed here: it ends even when the kernel's end never comes")
  } finally { shell.close() }
})

test("browserLook isolates throwing listeners, restores in-memory look when preview ends without storage, and handles storage clear", async () => {
  const dom = new JSDOM("<!doctype html><html><head></head><body></body></html>", { url: "https://cloud.test/terminal" })
  const { window } = dom
  let emitShow!: (look: PersonLook) => void
  let emitPreview!: (look: PersonLook | null) => void
  let storageEnabled = false
  const backing = new Map<string, string>()
  const throwingStorage = () => ({
    getItem: (key: string) => (storageEnabled ? backing.get(key) ?? null : null),
    setItem: (key: string, value: string) => {
      if (!storageEnabled) throw new Error("QuotaExceededError")
      backing.set(key, value)
    },
    removeItem: (key: string) => { backing.delete(key) },
  })

  const host = browserLook(
    window as unknown as Window,
    async (show, preview) => {
      emitShow = show
      emitPreview = preview
      return {
        set: async () => {},
        write: async () => {},
        layout: async () => {},
        deviceOnly: async () => {},
        resetLook: async () => {},
      }
    },
    throwingStorage,
  )

  const seen: string[] = []
  host.subscribe(() => { throw new Error("listener boom") })
  host.subscribe(look => { seen.push(look.theme) })

  try {
    emitShow(builtInLook("nord"))
    assert.equal(host.current().theme, "nord")
    assert.deepEqual(seen, ["nord"], "sibling listener still receives update when another listener throws")

    emitPreview(builtInLook("catppuccin-mocha"))
    assert.equal(host.current().theme, "catppuccin-mocha")
    emitPreview(null)
    assert.equal(host.current().theme, "nord", "ending preview restores last shown in-memory look even when localStorage writes failed")

    storageEnabled = true
    backing.clear()
    window.dispatchEvent(new window.StorageEvent("storage", { key: null }))
    assert.equal(host.current().theme, builtInLook("original").theme, "storage clear event (key=null) resets look to storage default")
  } finally {
    window.close()
  }
})

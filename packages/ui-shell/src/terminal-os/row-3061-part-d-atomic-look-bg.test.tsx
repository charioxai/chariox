// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import test, { type TestContext } from "node:test"
import { act } from "react"
;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true
import {
  createDataStore,
  personDocResource,
  startNavigator,
  type ClientStorage,
  type KernelEntry,
  type KernelId,
} from "@chariox/terminal-domain"
import { newPersonDocCopy, resolvedPersonDoc, writePersonDoc } from "@chariox/terminal-domain/dist/person-doc/person-doc-copy.js"
import { memoryPersonAssetStore } from "@chariox/terminal-domain/dist/platform/person-asset-store.js"
import { memoryPersonDocPersistence } from "@chariox/terminal-domain/dist/platform/person-doc-persistence.js"
import { FakePersonDocKernel, fakePersonDocKernels } from "@chariox/terminal-domain/dist/person-doc/fake-person-doc-kernel.testing.js"
import {
  builtInLook,
  initialShellState,
  lookKit,
  lookOwnerStorageName,
  lookStorageKey,
  lookStorageName,
  openOrRevealRoomWindow,
  phoneMediaQuery,
  saveShellState,
  type PersonLook,
} from "@chariox/terminal-os-model"
import { lookOfDocument } from "@chariox/terminal-os-model/dist/person-look-document.js"
import { browserLook } from "@chariox/ui-web-platform/browser-look"
import { startPersonDoc } from "@chariox/ui-web-platform/person-doc-start"
import { startTerminalOs, type TerminalOsOptions } from "./index.js"
import { preloadLandscape } from "../landscape.js"
import { FakeKernel, memoryStorage } from "./shell-test-support.js"

interface Deferred<T = void> {
  readonly promise: Promise<T>
  resolve(value: T): void
  reject(error: unknown): void
}

function deferred<T = void>(): Deferred<T> {
  let resolve!: (value: T) => void
  let reject!: (error: unknown) => void
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej })
  return { promise, resolve, reject }
}

const flush = (ms = 25) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })

// The product ends its wait for the look after about a second. A busy machine can spend that doing nothing,
// so a test that is not about this limit sets it out of reach.
const outOfReach = { initialLookTimeoutMs: 60_000 } as const
const lookLimit = 59_999

/** Takes the product's limits of these lengths out of real time: each runs out when the test says so. */
function limitsByHand(t: TestContext, ...lengths: readonly number[]) {
  const real = globalThis.setTimeout
  const held = new Map<number, () => void>()
  globalThis.setTimeout = ((callback: (...args: unknown[]) => void, delay?: number, ...args: unknown[]) => {
    if (delay === undefined || !lengths.includes(delay)) return real(callback, delay, ...args)
    held.set(delay, () => callback(...args))
    return real(() => {}, 0)
  }) as typeof setTimeout
  t.after(() => { globalThis.setTimeout = real })
  return {
    runOut: (length: number) => act(async () => {
      const run = held.get(length)
      assert.ok(run, "the product started this limit")
      run()
    }),
  }
}

/** Waits until `happened()`; the limit only ends a test whose event never comes. */
async function until(happened: () => boolean, what: string) {
  const end = Date.now() + 20_000
  while (!happened()) {
    assert.ok(Date.now() < end, `never happened: ${what}`)
    await flush(2)
  }
}

function makeNav(kernelId: KernelId, data: ReturnType<typeof createDataStore>, kernel = new FakeKernel(kernelId)) {
  const entries: KernelEntry[] = [{ kernelId, displayName: "desk", issuer: "cloud", presence: "online" }]
  const navigator = startNavigator({
    directory: { list: async () => entries, onChanged: () => () => {} },
    openKernelLink: () => kernel,
    data,
  })
  return { kernel, navigator }
}

/** Installs controllable Image.decode(), fetch(), URL.createObjectURL(), and matchMedia() on the test window. */
function installLandscapeHarness(t: TestContext, options: { readonly compact?: boolean; readonly failFetch?: boolean } = {}) {
  const view = document.defaultView!
  const originalFetch = globalThis.fetch
  const originalImage = view.Image
  const originalMatchMedia = view.matchMedia
  const originalCreateObjectUrl = URL.createObjectURL
  const originalRevokeObjectUrl = URL.revokeObjectURL
  const originalCaches = (view as unknown as { caches?: unknown }).caches
  const originalViewRaf = view.requestAnimationFrame
  const originalViewCancelRaf = view.cancelAnimationFrame
  const originalGlobalRaf = globalThis.requestAnimationFrame
  const originalGlobalCancelRaf = globalThis.cancelAnimationFrame

  let rafSeq = 0
  const rafTimers = new Map<number, ReturnType<typeof setTimeout>>()
  const fallbackRaf = ((cb: FrameRequestCallback) => {
    const id = ++rafSeq
    rafTimers.set(id, setTimeout(() => { rafTimers.delete(id); cb(Date.now()) }, 0))
    return id
  }) as typeof requestAnimationFrame
  const fallbackCancelRaf = (id: number) => {
    const timer = rafTimers.get(id)
    if (timer) { clearTimeout(timer); rafTimers.delete(id) }
  }
  view.requestAnimationFrame = fallbackRaf
  view.cancelAnimationFrame = fallbackCancelRaf
  globalThis.requestAnimationFrame = fallbackRaf
  globalThis.cancelAnimationFrame = fallbackCancelRaf

  let failFetch = Boolean(options.failFetch)
  const fetchedUrls: string[] = []
  const fetchCalls: { readonly url: string; readonly priority: string | undefined }[] = []
  const fetchGates = new Map<string, Deferred<void>>()
  const decodes: { readonly src: string; readonly fetchPriority: string; readonly gate: Deferred<void> }[] = []
  let blobSeq = 0
  const blobUrls = new Map<string, Blob>()
  const blobSources = new Map<string, string>()

  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit & { readonly priority?: string }) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url
    fetchedUrls.push(url)
    fetchCalls.push({ url, priority: init?.priority })
    for (const [pattern, gate] of fetchGates) {
      if (url.includes(pattern)) {
        await gate.promise
        break
      }
    }
    if (init?.signal?.aborted) throw new DOMException("Aborted", "AbortError")
    if (failFetch) throw new Error("offline")
    const isPreview = url.includes("-preview.")
    const bytes = new Uint8Array(isPreview
      ? [0x52, 0x49, 0x46, 0x46, 0x01, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50]
      : [0x52, 0x49, 0x46, 0x46, 0x02, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50])
    const tag = new Blob([bytes], { type: "image/webp" })
    ;(tag as Blob & { __testSourceUrl?: string }).__testSourceUrl = url
    return {
      ok: true,
      status: 200,
      headers: new Headers({ "content-type": "image/webp" }),
      blob: async () => tag,
    } as unknown as Response
  }) as typeof fetch

  URL.createObjectURL = (blob: Blob | MediaSource) => {
    const url = `blob:test-landscape-${++blobSeq}`
    if (blob instanceof Blob) {
      blobUrls.set(url, blob)
      const srcUrl = (blob as Blob & { __testSourceUrl?: string }).__testSourceUrl
      if (srcUrl) blobSources.set(url, srcUrl)
    }
    return url
  }
  URL.revokeObjectURL = (url: string) => { blobUrls.delete(url); blobSources.delete(url) }

  class ControllableImage {
    src = ""
    fetchPriority = ""
    naturalWidth = 1440
    naturalHeight = 900
    decode() {
      fetchedUrls.push(this.src)
      if (failFetch && !this.src.startsWith("blob:")) return Promise.reject(new Error("offline"))
      const gate = deferred<void>()
      decodes.push({ src: this.src, fetchPriority: this.fetchPriority, gate })
      return gate.promise
    }
  }
  Object.defineProperty(view, "Image", { configurable: true, writable: true, value: ControllableImage })
  Object.defineProperty(globalThis, "Image", { configurable: true, writable: true, value: ControllableImage })
  Object.defineProperty(view, "caches", { configurable: true, writable: true, value: undefined })

  let compact = Boolean(options.compact)
  let reducedTransparency = false
  const mediaListeners = new Map<string, Set<() => void>>()
  const notifyMedia = (query: string) => {
    for (const listener of [...(mediaListeners.get(query) ?? [])]) listener()
  }
  view.matchMedia = ((query: string) => ({
    get matches() {
      if (query === phoneMediaQuery) return compact
      if (query === "(prefers-reduced-transparency: reduce)") return reducedTransparency
      return false
    },
    media: query,
    addEventListener: (_type: string, listener: () => void) => {
      let set = mediaListeners.get(query)
      if (!set) { set = new Set(); mediaListeners.set(query, set) }
      set.add(listener)
    },
    removeEventListener: (_type: string, listener: () => void) => {
      mediaListeners.get(query)?.delete(listener)
    },
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
    onchange: null,
  })) as unknown as typeof view.matchMedia

  t.after(() => {
    for (const timer of rafTimers.values()) clearTimeout(timer)
    rafTimers.clear()
    view.requestAnimationFrame = originalViewRaf
    view.cancelAnimationFrame = originalViewCancelRaf
    globalThis.requestAnimationFrame = originalGlobalRaf
    globalThis.cancelAnimationFrame = originalGlobalCancelRaf
    globalThis.fetch = originalFetch
    Object.defineProperty(view, "Image", { configurable: true, writable: true, value: originalImage })
    Object.defineProperty(globalThis, "Image", { configurable: true, writable: true, value: originalImage })
    view.matchMedia = originalMatchMedia
    URL.createObjectURL = originalCreateObjectUrl
    URL.revokeObjectURL = originalRevokeObjectUrl
    Object.defineProperty(view, "caches", { configurable: true, writable: true, value: originalCaches })
  })

  return {
    fetchedUrls,
    fetchCalls,
    fetchGates,
    decodes,
    blobUrls,
    blobSources,
    wallSource(wallCssValue: string): string {
      const m = /^url\("([^"]+)"\)$/.exec(wallCssValue)
      const url = m?.[1] ?? ""
      return blobSources.get(url) ?? url
    },
    decodeSource(entry: { readonly src: string }): string {
      return blobSources.get(entry.src) ?? entry.src
    },
    setCompact(next: boolean) {
      if (compact === next) return
      compact = next
      notifyMedia(phoneMediaQuery)
    },
    setReducedTransparency(next: boolean) {
      if (reducedTransparency === next) return
      reducedTransparency = next
      notifyMedia("(prefers-reduced-transparency: reduce)")
    },
    setFailFetch(next: boolean) { failFetch = next },
    resolveAllDecodes() {
      for (const entry of decodes) entry.gate.resolve()
    },
  }
}

function setupAppContainer(t: TestContext) {
  document.documentElement.dataset.terminalBoot = "pending"
  document.body.innerHTML = `<div id="app"><p data-terminal-boot-placeholder role="status">Opening Chariox…</p></div>`
  t.after(() => {
    document.body.innerHTML = ""
    delete document.documentElement.dataset.terminalBoot
  })
}

test("Row 3061 (D1): a return visit opens the desk at once in the person's colours, however slow the picture, which then comes in one change", async t => {
  setupAppContainer(t)
  const harness = installLandscapeHarness(t, { compact: false })
  const storage = memoryStorage()
  const mocha = builtInLook("catppuccin-mocha")
  storage.local.setItem(lookStorageName, lookStorageKey.serialize(mocha))
  const data = createDataStore({ principal: "person-d1", persistence: null })
  const nav = makeNav("k-d1" as KernelId, data)
  const look = browserLook(
    document.defaultView!,
    async () => ({ set: async () => {}, write: async () => {}, layout: async () => {}, deviceOnly: async () => {}, resetLook: async () => {} }),
    () => storage.local,
  )

  // Nothing but the shell itself may open the desk: a limit of the length the product once had never runs out here.
  limitsByHand(t, 1500)
  const dispose = startTerminalOs(document, {
    identity: { principal: async () => "person-d1", lastPrincipal: () => "person-d1", userId: () => "person-d1" },
    storage: storage as unknown as ClientStorage,
    navigator: nav.navigator,
    data,
    look,
    ...outOfReach,
  })
  t.after(async () => { await act(async () => dispose()); await nav.navigator.close() })

  await until(() => document.documentElement.dataset.terminalBoot === "ready", "the desk while the picture is still loading")
  const root = document.querySelector<HTMLElement>(".terminal-os")!
  const wall = () => root.style.getPropertyValue("--landscape")
  assert.equal(document.getElementById("app")!.inert, false, "the desk takes typing")
  assert.equal(root.dataset.look, "catppuccin-mocha")
  assert.equal(document.documentElement.dataset.theme, "dark")
  assert.equal(wall(), "", "a plain wall")
  const walls: string[] = []
  const watch = new document.defaultView!.MutationObserver(() => { if (wall() !== (walls.at(-1) ?? "")) walls.push(wall()) })
  watch.observe(root, { attributes: true })
  t.after(() => watch.disconnect())
  await flush(30)
  await until(() => harness.decodes.some(d => harness.decodeSource(d).includes("catppuccin-mocha-desktop.")), "full decode started")
  await act(async () => { harness.resolveAllDecodes() })
  await until(() => harness.wallSource(wall()).includes("catppuccin-mocha-desktop."), "the sharp picture")
  await flush(20)
  assert.ok(walls.length >= 1 && walls.length <= 2, `preview then sharp picture: ${JSON.stringify(walls)}`)
  assert.match(harness.wallSource(wall()), /catppuccin-mocha-desktop\./)
  assert.equal(harness.fetchCalls.filter(c => /catppuccin-mocha-desktop\./.test(c.url)).length, 1, "the sharp picture was downloaded once")
})

test("Row 3061 (D2): without a line the desk opens in the look's colours over a plain wall, and the picture comes when the line is back", async t => {
  setupAppContainer(t)
  const harness = installLandscapeHarness(t, { compact: false, failFetch: true })
  const storage = memoryStorage()
  storage.local.setItem(lookStorageName, lookStorageKey.serialize(builtInLook("original")))
  const data = createDataStore({ principal: "person-d2", persistence: null })
  const nav = makeNav("k-d2" as KernelId, data)
  const look = browserLook(
    document.defaultView!,
    async () => ({ set: async () => {}, write: async () => {}, layout: async () => {}, deviceOnly: async () => {}, resetLook: async () => {} }),
    () => storage.local,
  )

  const dispose = startTerminalOs(document, {
    identity: { principal: async () => "person-d2", lastPrincipal: () => "person-d2", userId: () => "person-d2" },
    storage: storage as unknown as ClientStorage,
    navigator: nav.navigator,
    data,
    look,
    ...outOfReach,
  })
  t.after(async () => { await act(async () => dispose()); await nav.navigator.close() })

  await until(() => document.documentElement.dataset.terminalBoot === "ready", "the desk although the picture cannot be had")
  const root = document.querySelector<HTMLElement>(".terminal-os")!
  assert.equal(document.documentElement.dataset.terminalBoot, "ready", "opens with look colour when offline")
  assert.equal(root.style.getPropertyValue("--landscape"), "", "no background set")

  harness.setFailFetch(false)
  document.defaultView!.dispatchEvent(new document.defaultView!.Event("online"))
  await until(() => { harness.resolveAllDecodes(); return root.style.getPropertyValue("--landscape") !== "" }, "the picture once the line is back")
  assert.match(root.style.getPropertyValue("--landscape"), /original-desktop/)
  const pictures = harness.decodes.length
  document.defaultView!.dispatchEvent(new document.defaultView!.Event("online"))
  await flush(30)
  assert.equal(harness.decodes.length, pictures, "a picture that is there is not loaded again")
})

// D3 demanded the loading screen until the look was known. The desk now opens at once, so it demands instead that the colours
// then come in one change as soon as the answer is there, and the picture in one more, with no other picture before it.
for (const ownPicture of [false, true]) {
  test(`Row 3061 (D3${ownPicture ? " own picture" : ""}): dark-first (empty localStorage) opens the desk with a plain wall, then turns dark with the answer and shows its picture in one more change, typed text kept, no other picture first`, async t => {
    setupAppContainer(t)
    const harness = installLandscapeHarness(t, { compact: false })
    const storage = memoryStorage()
    const who = `person-d3-${ownPicture}`
    const data = createDataStore({ principal: who, persistence: null })
    const persistence = memoryPersonDocPersistence()
    const store = deferred<void>()
    const heldPersistence: typeof persistence = {
      ...persistence,
      update: async (owner, change) => { await store.promise; return persistence.update(owner, change) },
    }
    const assetBytes = new Uint8Array([0x52, 0x49, 0x46, 0x46, 0x10, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50])
    const bgRef = { sha256: createHash("sha256").update(assetBytes).digest("hex"), size: assetBytes.length, type: "image/webp" }
    const pdKernel = new FakePersonDocKernel(`k-d3-${ownPicture}` as KernelId)
    pdKernel.handle({ WritePersonAsset: { sha256: bgRef.sha256, size: assetBytes.length, offset: 0, data_base64: Buffer.from(assetBytes).toString("base64") } })
    const seeded = writePersonDoc(newPersonDocCopy(who, "1111111111111111"), [
      { path: "appearance.active", value: "catppuccin-mocha" },
      ...(ownPicture ? [{ path: "appearance.overrides.catppuccin-mocha.background-image", value: bgRef }] : []),
    ], 100)
    pdKernel.handle({ SyncPersonDoc: { after: 0, entries: seeded.entries.map(item => item.entry) } })
    const syncGate = deferred<void>()
    const fakeKernels = fakePersonDocKernels([pdKernel])
    const gatedPort: typeof fakeKernels.port = {
      ...fakeKernels.port,
      send: async (kernelId, request) => {
        await syncGate.promise
        return fakeKernels.port.send(kernelId, request)
      },
    }
    let closePd = () => {}
    const look = browserLook(
      document.defaultView!,
      async (show, preview) => {
        const client = startPersonDoc({ kernels: gatedPort, data, resource: personDocResource, lookKit, show, preview, store: { persistence: heldPersistence, assets: memoryPersonAssetStore() } })
        closePd = client.close
        return client
      },
      () => storage.local,
    )
    const nav = makeNav(`k-d3-${ownPicture}` as KernelId, data)
    const dispose = startTerminalOs(document, {
      identity: { principal: async () => who, lastPrincipal: () => who, userId: () => who },
      storage: storage as unknown as ClientStorage,
      navigator: nav.navigator,
      data,
      look,
      ...outOfReach,
    })
    t.after(async () => { syncGate.resolve(); store.resolve(); closePd(); await act(async () => dispose()); await nav.navigator.close() })

    await until(() => document.documentElement.dataset.terminalBoot === "ready", "the desk while the kernel has not answered")
    const root = document.querySelector<HTMLElement>(".terminal-os")!
    const picture = () => root.style.getPropertyValue("--landscape")
    // Everything the look paints: the theme, light or dark, its colours, the picture.
    const whole = () => [root.dataset.look, document.documentElement.dataset.theme, root.style.colorScheme, root.style.getPropertyValue("--ink"), root.style.getPropertyValue("--paper"), picture()].join("|")
    assert.equal(picture(), "", "a plain wall until the look is known")
    assert.equal(harness.fetchedUrls.length, 0, "no picture is asked for while the kernel has not answered")
    await until(() => document.querySelector("[data-prompt-input]") !== null, "the prompt field")
    const field = document.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    await act(async () => {
      field.focus()
      Object.getOwnPropertyDescriptor(document.defaultView!.HTMLTextAreaElement.prototype, "value")!.set!.call(field, "typed before the look")
      field.dispatchEvent(new document.defaultView!.Event("input", { bubbles: true }))
    })

    const before = whole()
    const changes: string[] = []
    const watch = new document.defaultView!.MutationObserver(() => { if (whole() !== (changes.at(-1) ?? before)) changes.push(whole()) })
    watch.observe(document.documentElement, { attributes: true, subtree: true })
    t.after(() => watch.disconnect())

    await act(async () => { syncGate.resolve() })
    await until(() => harness.decodes.some(d => ownPicture ? d.src.startsWith("blob:") : harness.decodeSource(d).includes("catppuccin-mocha-desktop.")), "a decode of the dark picture")
    assert.equal(changes.length, 1, `the colours do not wait for the picture: ${JSON.stringify(changes)}`)
    assert.equal(root.dataset.look, "catppuccin-mocha")
    assert.equal(picture(), "", "a plain wall until the picture can be drawn")
    await act(async () => { harness.resolveAllDecodes() })
    await until(() => ownPicture ? picture() !== "" : harness.wallSource(picture()).includes("catppuccin-mocha-desktop."), "the picture")
    await flush(20)

    const changeCount: number = changes.length
    assert.ok(ownPicture ? changeCount === 2 : changeCount >= 2 && changeCount <= 3, `colours then preview/full only: ${JSON.stringify(changes)}`)
    assert.equal(changes.at(-1), changes[0] + picture(), "the final change is the picture alone")
    assert.equal(root.dataset.look, "catppuccin-mocha")
    assert.equal(document.documentElement.dataset.theme, "dark")
    assert.match(ownPicture ? picture() : harness.wallSource(picture()), ownPicture ? /^url\("blob:test-landscape-/ : /catppuccin-mocha-desktop\./)
    assert.ok(harness.fetchedUrls.every(u => u.startsWith("blob:") || (!ownPicture && u.includes("catppuccin-mocha-desktop"))), "no other picture was asked for")
    assert.equal(document.querySelector("[data-prompt-input]"), field, "the same prompt field")
    assert.equal(field.value, "typed before the look")
    assert.equal(document.activeElement, field, "still typing in it")
  })
}

test("Row 3061 (D4): a late machine: the desk opens in the built-in look without hanging, then takes the person's colours with the answer and their picture after it", async t => {
  setupAppContainer(t)
  const harness = installLandscapeHarness(t, { compact: false })
  const storage = memoryStorage()
  const data = createDataStore({ principal: "person-d4", persistence: null })
  const persistence = memoryPersonDocPersistence()
  const pdKernel = new FakePersonDocKernel("k-d4" as KernelId)
  const seeded = writePersonDoc(newPersonDocCopy("person-d4", "2222222222222222"), [{ path: "appearance.active", value: "catppuccin-mocha" }], 100)
  pdKernel.handle({ SyncPersonDoc: { after: 0, entries: seeded.entries.map(item => item.entry) } })
  const lateSync = deferred<void>()
  const fakeKernels = fakePersonDocKernels([pdKernel])
  const gatedPort = {
    ...fakeKernels.port,
    send: async (kernelId: KernelId, request: Parameters<typeof fakeKernels.port.send>[1]) => {
      await lateSync.promise
      return fakeKernels.port.send(kernelId, request)
    },
  }
  let closePd = () => {}
  const look = browserLook(
    document.defaultView!,
    async (show, preview) => {
      const client = startPersonDoc({
        kernels: gatedPort,
        data,
        resource: personDocResource,
        lookKit,
        show,
        preview,
        store: { persistence },
      })
      closePd = client.close
      return client
    },
    () => storage.local,
  )
  const nav = makeNav("k-d4" as KernelId, data)

  const limits = limitsByHand(t, lookLimit)
  const opts: TerminalOsOptions = {
    identity: { principal: async () => "person-d4", lastPrincipal: () => "person-d4", userId: () => "person-d4" },
    storage: storage as unknown as ClientStorage,
    navigator: nav.navigator,
    data,
    look,
    ...outOfReach,
    initialLookTimeoutMs: lookLimit,
  }
  const dispose = startTerminalOs(document, opts)
  t.after(async () => { closePd(); await act(async () => dispose()); await nav.navigator.close() })

  await until(() => document.documentElement.dataset.terminalBoot === "ready", "the desk while the kernel has not answered")
  await limits.runOut(lookLimit)
  await until(() => harness.decodes.length >= 1, "a decode after the look's limit")
  assert.ok(harness.fetchedUrls.some(u => u.includes("original-desktop")), "falls back to built-in original background after timeout")
  await act(async () => { harness.resolveAllDecodes() })
  const root = document.querySelector<HTMLElement>(".terminal-os")!
  await until(() => root.style.getPropertyValue("--landscape") !== "", "the built-in picture")
  assert.equal(document.documentElement.dataset.terminalBoot, "ready", "desk opens instead of hanging")
  assert.equal(root.dataset.look, "original")
  const originalBg = root.style.getPropertyValue("--landscape")
  assert.match(originalBg, /^url\("/)

  const walls: string[] = []
  const watch = new document.defaultView!.MutationObserver(() => { const wall = root.style.getPropertyValue("--landscape"); if (wall !== walls.at(-1)) walls.push(wall) })
  watch.observe(root, { attributes: true })
  t.after(() => watch.disconnect())
  await act(async () => { lateSync.resolve() })
  await until(() => root.dataset.look === "catppuccin-mocha", "the person's colours before their picture")
  assert.equal(root.style.getPropertyValue("--landscape"), "", "the built-in picture does not stay behind the other look's colours")
  await until(() => { harness.resolveAllDecodes(); return harness.wallSource(root.style.getPropertyValue("--landscape")).includes("catppuccin-mocha-desktop.") }, "the person's sharp picture")
  assert.match(harness.wallSource(root.style.getPropertyValue("--landscape")), /catppuccin-mocha-desktop\./)
  assert.equal(walls.at(-1), root.style.getPropertyValue("--landscape"))
  assert.ok(walls.filter(wall => wall !== "" && wall !== originalBg).every(wall => harness.wallSource(wall).includes("catppuccin-mocha-desktop")), "only the person's look picture (preview and full)")
})

test("Row 3061 (D5): a person-asset background file on a fresh browser: the desk opens with a plain wall, the file comes once, no built-in picture before it", async t => {
  setupAppContainer(t)
  const harness = installLandscapeHarness(t, { compact: false })
  const storage = memoryStorage()
  const data = createDataStore({ principal: "person-d5", persistence: null })
  const persistence = memoryPersonDocPersistence()
  const assetStore = memoryPersonAssetStore()
  const assetBytes = new Uint8Array([0x52, 0x49, 0x46, 0x46, 0x10, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50])
  const bgRef = { sha256: createHash("sha256").update(assetBytes).digest("hex"), size: assetBytes.length, type: "image/webp" }
  await assetStore.write("person-d5", bgRef.sha256, assetBytes)

  const copy = writePersonDoc(newPersonDocCopy("person-d5", "3333333333333333"), [
    { path: "appearance.active", value: "catppuccin-mocha" },
    { path: "appearance.overrides.catppuccin-mocha.background-image", value: bgRef },
  ], 100)
  const docLook = lookOfDocument(resolvedPersonDoc(copy), lookKit) as PersonLook & { readonly background?: typeof bgRef }
  assert.deepEqual(docLook.background, bgRef, "lookOfDocument carries person-asset background reference")
  const roundTripped = lookStorageKey.parse(lookStorageKey.serialize(docLook)) as (PersonLook & { readonly background?: typeof bgRef }) | undefined
  assert.deepEqual(roundTripped?.background, bgRef, "lookStorageKey round-trips person-asset background reference")

  const pdKernel = new FakePersonDocKernel("k-d5" as KernelId)
  pdKernel.handle({ SyncPersonDoc: { after: 0, entries: copy.entries.map(item => item.entry) } })
  const fakeKernels = fakePersonDocKernels([pdKernel])
  let closePd = () => {}
  const look = browserLook(
    document.defaultView!,
    async (show, preview) => {
      const client = startPersonDoc({
        kernels: fakeKernels.port,
        data,
        resource: personDocResource,
        lookKit,
        show,
        preview,
        store: { persistence, assets: assetStore },
      })
      closePd = client.close
      return client
    },
    () => storage.local,
  )
  const nav = makeNav("k-d5" as KernelId, data)

  const dispose = startTerminalOs(document, {
    identity: { principal: async () => "person-d5", lastPrincipal: () => "person-d5", userId: () => "person-d5" },
    storage: storage as unknown as ClientStorage,
    navigator: nav.navigator,
    data,
    look,
    ...outOfReach,
  })
  t.after(async () => { closePd(); await act(async () => dispose()); await nav.navigator.close() })

  await until(() => document.documentElement.dataset.terminalBoot === "ready", "the desk before the picture")
  const root = document.querySelector<HTMLElement>(".terminal-os")!
  const wall = () => document.querySelector<HTMLElement>(".terminal-os")!.style.getPropertyValue("--landscape")
  await until(() => harness.decodes.length >= 1, "a decode of the person-asset file")
  assert.equal(wall(), "", "a plain wall until the file is decoded")
  assert.ok(harness.fetchedUrls.every(u => u.startsWith("blob:")), "does NOT fetch built-in crop when theme has its own person-asset background")

  await act(async () => { harness.resolveAllDecodes() })
  await until(() => wall() !== "", "the picture")
  assert.equal(root.dataset.look, "catppuccin-mocha")
  assert.match(wall(), /^url\("blob:test-landscape-/)
})

test("Row 3061 (D6): phone-390-room-reload paints Room content BEFORE initial reveal (no 0-100ms empty Room)", async t => {
  setupAppContainer(t)
  const harness = installLandscapeHarness(t, { compact: true })
  const view = document.defaultView!
  const originalRaf = globalThis.requestAnimationFrame
  const originalViewRaf = view.requestAnimationFrame
  const frames: FrameRequestCallback[] = []
  const stubRaf = ((cb: FrameRequestCallback) => { frames.push(cb); return frames.length }) as typeof requestAnimationFrame
  globalThis.requestAnimationFrame = stubRaf
  view.requestAnimationFrame = stubRaf
  t.after(() => { globalThis.requestAnimationFrame = originalRaf; view.requestAnimationFrame = originalViewRaf })

  const storage = memoryStorage()
  storage.local.setItem(lookStorageName, lookStorageKey.serialize(builtInLook("original")))
  const data = createDataStore({ principal: "person-d6", persistence: null })
  const nav = makeNav("k-d6" as KernelId, data)

  const withRoom = openOrRevealRoomWindow(initialShellState(), { id: "w-1", title: "room-01", kind: "room", kernel: "k-d6", roomId: "r-1" })
  saveShellState(storage as unknown as ClientStorage, "person-d6", withRoom)

  const look = browserLook(
    view,
    async () => ({ set: async () => {}, write: async () => {}, layout: async () => {}, deviceOnly: async () => {}, resetLook: async () => {} }),
    () => storage.local,
  )
  const dispose = startTerminalOs(document, {
    identity: { principal: async () => "person-d6", lastPrincipal: () => "person-d6", userId: () => "person-d6" },
    storage: storage as unknown as ClientStorage,
    navigator: nav.navigator,
    data,
    look,
    ...outOfReach,
  })
  try {
    await until(() => harness.decodes.length >= 1, "a decode of the wall")
    await flush(50)
    await act(async () => { harness.resolveAllDecodes() })
    await until(() => document.documentElement.dataset.terminalBoot === "ready", "the phone reveal")
    await flush(40)

    assert.equal(document.documentElement.dataset.terminalBoot, "ready", "phone Room reload revealed")
    const roomContent = document.querySelector(".room-shell, .room-window, [data-room-view], .room-panel")
    assert.ok(roomContent, "Room content must already be rendered on Frame 1 of reveal without waiting for post-paint rAF")
  } finally {
    await act(async () => dispose())
    await nav.navigator.close()
  }
})

test("Row 3061 (D7): second load with stored dark look reveals without waiting on hung personDoc/kernel", async t => {
  setupAppContainer(t)
  const harness = installLandscapeHarness(t, { compact: false })
  const storage = memoryStorage()
  storage.local.setItem(lookStorageName, lookStorageKey.serialize(builtInLook("catppuccin-mocha")))
  const data = createDataStore({ principal: "person-d7", persistence: null })
  const nav = makeNav("k-d7" as KernelId, data)
  // Hung personDoc client: never resolves on second load!
  const look = browserLook(document.defaultView!, () => new Promise(() => {}), () => storage.local)

  const dispose = startTerminalOs(document, {
    identity: { principal: async () => "person-d7", lastPrincipal: () => "person-d7", userId: () => "person-d7" },
    storage: storage as unknown as ClientStorage,
    navigator: nav.navigator,
    data,
    look,
    ...outOfReach,
  })
  try {
    await until(() => harness.decodes.length >= 1, "a decode of the stored look's background")
    assert.ok(harness.fetchedUrls.some(u => u.includes("catppuccin-mocha-desktop")), "immediately starts dark full crop without waiting on personDoc")
    await act(async () => { harness.resolveAllDecodes() })
    await until(() => document.documentElement.dataset.terminalBoot === "ready", "the reveal")
    const root = document.querySelector<HTMLElement>(".terminal-os")!
    assert.equal(document.documentElement.dataset.terminalBoot, "ready", "reveals right after dark background decodes")
    assert.equal(root.dataset.look, "catppuccin-mocha")
    assert.match(root.style.getPropertyValue("--landscape"), /^url\("/)
  } finally {
    await act(async () => dispose())
    await nav.navigator.close()
  }
})

test("Row 3061 (D8): lookStorageKey.parse rejects tampered/non-image background refs fail-closed", () => {
  const base = JSON.parse(lookStorageKey.serialize(builtInLook("catppuccin-mocha"))) as Record<string, unknown>
  const badType = lookStorageKey.parse(JSON.stringify({ ...base, background: { sha256: "a".repeat(64), size: 12, type: "text/html" } }))
  assert.equal(badType, undefined, "rejects non-image MIME fail-closed")
  const badHash = lookStorageKey.parse(JSON.stringify({ ...base, background: { sha256: "not-hex", size: 12, type: "image/webp" } }))
  assert.equal(badHash, undefined, "rejects invalid sha256 fail-closed")
  const badSize = lookStorageKey.parse(JSON.stringify({ ...base, background: { sha256: "a".repeat(64), size: 0, type: "image/webp" } }))
  assert.equal(badSize, undefined, "rejects non-positive size fail-closed")
})

for (const themeId of ["original", "catppuccin-mocha"] as const) {
  test(`Row 3061 (D9-${themeId}): brand-new browser with confirmedLook + custom background only on kernel opens at once in that look, and the kernel's file comes once, no built-in picture before it`, async t => {
    setupAppContainer(t)
    const harness = installLandscapeHarness(t, { compact: false })
    const storage = memoryStorage()
    const data = createDataStore({ principal: `person-d9-${themeId}`, persistence: null })
    const persistence = memoryPersonDocPersistence()
    // Empty browser asset store: the custom background lives ONLY on the kernel!
    const assetStore = memoryPersonAssetStore()
    const assetBytes = new Uint8Array([0x52, 0x49, 0x46, 0x46, 0x10, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50])
    const bgRef = { sha256: createHash("sha256").update(assetBytes).digest("hex"), size: assetBytes.length, type: "image/webp" }

    const copy = writePersonDoc(newPersonDocCopy(`person-d9-${themeId}`, "4444444444444444"), [
      { path: "appearance.active", value: themeId },
      { path: `appearance.overrides.${themeId}.background-image`, value: bgRef },
    ], 100)
    const confirmedLook = lookOfDocument(resolvedPersonDoc(copy), lookKit)

    const pdKernel = new FakePersonDocKernel(`k-d9-${themeId}` as KernelId)
    pdKernel.handle({
      WritePersonAsset: {
        sha256: bgRef.sha256,
        size: assetBytes.length,
        offset: 0,
        data_base64: Buffer.from(assetBytes).toString("base64"),
      },
    })
    pdKernel.handle({ SyncPersonDoc: { after: 0, entries: copy.entries.map(item => item.entry) } })
    const fakeKernels = fakePersonDocKernels([pdKernel])
    // Real kernel SyncPersonDoc takes network/IPC RTT while confirmedLook is already known.
    const delayedPort: typeof fakeKernels.port = {
      ...fakeKernels.port,
      send: async (kernel, request) => {
        await new Promise(r => setTimeout(r, 25))
        return fakeKernels.port.send(kernel, request)
      },
    }
    let closePd = () => {}
    const look = browserLook(
      document.defaultView!,
      async (show, preview) => {
        const client = startPersonDoc({
          kernels: delayedPort,
          data,
          resource: personDocResource,
          lookKit,
          show,
          preview,
          store: { persistence, assets: assetStore },
        })
        closePd = client.close
        return client
      },
      () => storage.local,
      confirmedLook,
    )
    const nav = makeNav(`k-d9-${themeId}` as KernelId, data)

    const dispose = startTerminalOs(document, {
      identity: { principal: async () => `person-d9-${themeId}`, lastPrincipal: () => `person-d9-${themeId}`, userId: () => `person-d9-${themeId}` },
      storage: storage as unknown as ClientStorage,
      navigator: nav.navigator,
      data,
      look,
      ...outOfReach,
    })
    t.after(async () => { closePd(); await act(async () => dispose()); await nav.navigator.close() })

    await until(() => document.documentElement.dataset.terminalBoot === "ready", "the desk before the file")
    const root = document.querySelector<HTMLElement>(".terminal-os")!
    const wall = () => root.style.getPropertyValue("--landscape")
    assert.equal(root.dataset.look, themeId)
    assert.equal(wall(), "", "a plain wall until the kernel's file is there")
    await until(() => harness.decodes.length >= 1, "a decode of the kernel's file")
    assert.ok(harness.fetchedUrls.every(u => u.startsWith("blob:")), "fetches kernel asset blob rather than built-in crop")
    await act(async () => { harness.resolveAllDecodes() })
    await until(() => wall() !== "", "the picture")
    assert.match(wall(), /^url\("blob:test-landscape-/, "person-asset background fetched from kernel")
  })
}

for (const themeId of ["original", "catppuccin-mocha"] as const) {
  test(`Row 3061 (D10-${themeId}): brand-new browser without confirmedLook opens the desk with a plain wall before the kernel answers, then shows the kernel custom background once, the store still held`, async t => {
    setupAppContainer(t)
    const harness = installLandscapeHarness(t, { compact: false })
    const storage = memoryStorage()
    const data = createDataStore({ principal: `person-d10-${themeId}`, persistence: null })
    const innerPersistence = memoryPersonDocPersistence()
    // The order of a real network: the browser's empty store is read before the kernel answers, and the store then takes
    // nothing until the background has been shown.
    const emptyRead = deferred<void>()
    const store = deferred<void>()
    let stored = 0
    const heldPersistence: typeof innerPersistence = {
      ...innerPersistence,
      read: owner => {
        const copy = innerPersistence.read(owner)
        void copy.then(() => emptyRead.resolve())
        return copy
      },
      update: async (owner, change) => {
        await store.promise
        const copy = await innerPersistence.update(owner, change)
        stored += 1
        return copy
      },
    }
    const assetStore = memoryPersonAssetStore()
    const assetBytes = new Uint8Array([0x52, 0x49, 0x46, 0x46, 0x10, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50])
    const bgRef = { sha256: createHash("sha256").update(assetBytes).digest("hex"), size: assetBytes.length, type: "image/webp" }
    const copy = writePersonDoc(newPersonDocCopy(`person-d10-${themeId}`, "5555555555555555"), [
      { path: "appearance.active", value: themeId },
      { path: `appearance.overrides.${themeId}.background-image`, value: bgRef },
    ], 100)
    const pdKernel = new FakePersonDocKernel(`k-d10-${themeId}` as KernelId)
    pdKernel.handle({
      WritePersonAsset: { sha256: bgRef.sha256, size: assetBytes.length, offset: 0, data_base64: Buffer.from(assetBytes).toString("base64") },
    })
    pdKernel.handle({ SyncPersonDoc: { after: 0, entries: copy.entries.map(item => item.entry) } })
    const fakeKernels = fakePersonDocKernels([pdKernel])
    // The kernel answers only when the test says so.
    const answer = deferred<void>()
    const answersAfterTheRead: typeof fakeKernels.port = {
      ...fakeKernels.port,
      send: async (kernel, request) => {
        await emptyRead.promise
        await answer.promise
        return fakeKernels.port.send(kernel, request)
      },
    }
    let closePd = () => {}
    const look = browserLook(
      document.defaultView!,
      async (show, preview) => {
        const client = startPersonDoc({
          kernels: answersAfterTheRead,
          data,
          resource: personDocResource,
          lookKit,
          show,
          preview,
          store: { persistence: heldPersistence, assets: assetStore },
        })
        closePd = client.close
        return client
      },
      () => storage.local,
    )
    const nav = makeNav(`k-d10-${themeId}` as KernelId, data)

    const dispose = startTerminalOs(document, {
      identity: { principal: async () => `person-d10-${themeId}`, lastPrincipal: () => `person-d10-${themeId}`, userId: () => `person-d10-${themeId}` },
      storage: storage as unknown as ClientStorage,
      navigator: nav.navigator,
      data,
      look,
      ...outOfReach,
    })
    t.after(async () => { answer.resolve(); store.resolve(); closePd(); await act(async () => dispose()); await nav.navigator.close() })

    await until(() => document.documentElement.dataset.terminalBoot === "ready", "the desk while the kernel has not answered")
    // The watcher below can still fire while the desk is taken down.
    const wall = () => document.querySelector<HTMLElement>(".terminal-os")?.style.getPropertyValue("--landscape") ?? ""
    assert.equal(document.getElementById("app")!.inert, false, "the desk takes typing")
    assert.equal(wall(), "", "a plain wall until the look is known")
    const walls: string[] = []
    const watch = new document.defaultView!.MutationObserver(() => { if (wall() && wall() !== walls.at(-1)) walls.push(wall()) })
    watch.observe(document.getElementById("app")!, { subtree: true, attributes: true })
    t.after(() => watch.disconnect())

    await act(async () => { answer.resolve() })
    await until(() => harness.decodes.length >= 1, "a decode of the background while the store is held")
    assert.equal(wall(), "", "still plain while the picture is decoded")
    await act(async () => { harness.resolveAllDecodes() })
    await until(() => wall() !== "", "the picture")
    assert.equal(stored, 0, "neither the desk nor the picture waited for the store")
    assert.equal(walls.length, 1, "the picture came once")
    assert.ok(harness.fetchedUrls.every(u => u.startsWith("blob:")), "the built-in picture was never asked for")
    const root = document.querySelector<HTMLElement>(".terminal-os")!
    assert.equal(document.documentElement.dataset.terminalBoot, "ready")
    assert.equal(root.dataset.look, themeId)
    assert.match(root.style.getPropertyValue("--landscape"), /^url\("blob:test-landscape-/, "person-asset background fetched from kernel is set on frame 1")
  })
}

// The desk is open while the first look is still on its way, so the person can already pick a theme there.
for (const firstBy of ["the kernel's answer", "the look's limit"] as const) {
  test(`Row 3061 (D11, first look by ${firstBy}): a theme the person picks during the wait is painted after the first look`, async t => {
    setupAppContainer(t)
    const harness = installLandscapeHarness(t, { compact: false })
    const storage = memoryStorage()
    const who = "person-d11"
    const data = createDataStore({ principal: who, persistence: null })
    const persistence = memoryPersonDocPersistence()
    const pdKernel = new FakePersonDocKernel("k-d11" as KernelId)
    const seeded = writePersonDoc(newPersonDocCopy(who, "6666666666666666"), [{ path: "appearance.active", value: "catppuccin-mocha" }], 100)
    pdKernel.handle({ SyncPersonDoc: { after: 0, entries: seeded.entries.map(item => item.entry) } })
    const answer = deferred<void>()
    const fakeKernels = fakePersonDocKernels([pdKernel])
    const gatedPort: typeof fakeKernels.port = {
      ...fakeKernels.port,
      send: async (kernelId, request) => {
        await answer.promise
        return fakeKernels.port.send(kernelId, request)
      },
    }
    let closePd = () => {}
    const look = browserLook(
      document.defaultView!,
      async (show, preview) => {
        const client = startPersonDoc({ kernels: gatedPort, data, resource: personDocResource, lookKit, show, preview, store: { persistence, assets: memoryPersonAssetStore() } })
        closePd = client.close
        return client
      },
      () => storage.local,
    )
    const nav = makeNav("k-d11" as KernelId, data)
    const limits = limitsByHand(t, lookLimit)
    const dispose = startTerminalOs(document, {
      identity: { principal: async () => who, lastPrincipal: () => who, userId: () => who },
      storage: storage as unknown as ClientStorage,
      navigator: nav.navigator,
      data,
      look,
      ...outOfReach,
      initialLookTimeoutMs: lookLimit,
    })
    t.after(async () => { answer.resolve(); closePd(); await act(async () => dispose()); await nav.navigator.close() })

    await until(() => document.documentElement.dataset.terminalBoot === "ready", "the desk while the kernel has not answered")
    const root = document.querySelector<HTMLElement>(".terminal-os")!
    const unanswered = firstBy === "the look's limit"
    if (unanswered) await limits.runOut(lookLimit)
    else await act(async () => { answer.resolve() })
    await until(() => harness.decodes.length >= 1, "a decode of the first look's picture")

    const picked = unanswered ? "catppuccin-mocha" : "original"
    await act(async () => { await (await look.document!()).set([{ path: "appearance.active", value: picked }]) })
    await until(() => look.current().theme === picked, "the person's choice")

    await until(() => { harness.resolveAllDecodes(); return root.dataset.look === picked && root.style.getPropertyValue("--landscape") !== "" }, "the picked theme with its picture")
    await flush(20)
    assert.equal(root.dataset.look, picked)
    assert.equal(document.documentElement.dataset.theme, picked === "original" ? "light" : "dark")
    assert.ok(harness.fetchedUrls.some(u => u.includes(`${picked}-desktop`)), "the picked theme's picture was asked for")
  })
}

/** A browser that knows nothing yet, and a kernel that holds the person's document and answers when `answer` is called. */
function firstVisit(t: TestContext, who: string, options: Partial<TerminalOsOptions> = {}, places: Parameters<typeof writePersonDoc>[1] = []) {
  const storage = memoryStorage()
  const data = createDataStore({ principal: who, persistence: null })
  const pdKernel = new FakePersonDocKernel(`k-${who}` as KernelId)
  const seeded = writePersonDoc(newPersonDocCopy(who, "7777777777777777"), [{ path: "appearance.active", value: "catppuccin-mocha" }, ...places], 100)
  pdKernel.handle({ SyncPersonDoc: { after: 0, entries: seeded.entries.map(item => item.entry) } })
  const answered = deferred<void>()
  const fakeKernels = fakePersonDocKernels([pdKernel])
  const gatedPort: typeof fakeKernels.port = {
    ...fakeKernels.port,
    send: async (kernelId, request) => {
      await answered.promise
      return fakeKernels.port.send(kernelId, request)
    },
  }
  let closePd = () => {}
  const look = browserLook(
    document.defaultView!,
    async (show, preview) => {
      const client = startPersonDoc({ kernels: gatedPort, data, resource: personDocResource, lookKit, show, preview, store: { persistence: memoryPersonDocPersistence(), assets: memoryPersonAssetStore() } })
      closePd = client.close
      return client
    },
    () => storage.local,
  )
  const nav = makeNav(`k-${who}` as KernelId, data)
  const dispose = startTerminalOs(document, {
    identity: { principal: async () => who, lastPrincipal: () => who, userId: () => who },
    storage: storage as unknown as ClientStorage,
    navigator: nav.navigator,
    data,
    look,
    ...outOfReach,
    ...options,
  })
  t.after(async () => { answered.resolve(); closePd(); await act(async () => dispose()); await nav.navigator.close() })
  return { answer: () => answered.resolve(), wall: () => document.querySelector<HTMLElement>(".terminal-os")?.style.getPropertyValue("--landscape") ?? "" }
}

// Where the dock and the agents panel stand comes with the same answer as the colours: the open desk takes both in one step.
for (const own of [
  { name: "a hidden dock and an unpinned panel", dockHidden: true, panelPinned: false, panelWidth: "compact" },
  { name: "a wide pinned panel", dockHidden: false, panelPinned: true, panelWidth: "expanded" },
] as const) {
  test(`Row 3061 (D12, ${own.name}): on a first visit the person's own dock, panel and colours come in one step`, async t => {
    setupAppContainer(t)
    const harness = installLandscapeHarness(t, { compact: false })
    // What a person sees on the open desk, at every frame: the dock, the panel, the colours.
    const seen: string[] = []
    let watching = true
    const readFrame = () => {
      if (!watching) return
      if (document.documentElement.dataset.terminalBoot === "ready") {
        const panel = document.querySelector<HTMLElement>("[data-agents-panel]")
        const state = JSON.stringify({
          dockHidden: document.querySelector("[data-dock]")?.getAttribute("data-dock-hidden"),
          panel: panel ? panel.dataset.width : "closed",
          look: document.querySelector<HTMLElement>(".terminal-os")?.dataset.look,
        })
        if (state !== seen.at(-1)) seen.push(state)
      }
      requestAnimationFrame(readFrame)
    }
    requestAnimationFrame(readFrame)
    t.after(() => { watching = false })
    const page = firstVisit(t, "person-d12", {}, [
      { path: "layout.desktop.dockHidden", value: own.dockHidden },
      { path: "layout.desktop.panelPinned", value: own.panelPinned },
      { path: "layout.desktop.panelWidth", value: own.panelWidth },
    ])

    await until(() => document.documentElement.dataset.terminalBoot === "ready", "the desk while the kernel has not answered")
    await flush(20)
    await act(async () => { page.answer() })
    await until(() => harness.decodes.length >= 1, "a decode of the person's picture")
    await flush(20)
    await act(async () => { harness.resolveAllDecodes() })
    await until(() => page.wall() !== "", "the picture")
    await flush(30)
    assert.deepEqual(seen, [
      JSON.stringify({ dockHidden: "false", panel: "compact", look: "original" }),
      JSON.stringify({ dockHidden: String(own.dockHidden), panel: own.panelPinned ? own.panelWidth : "closed", look: "catppuccin-mocha" }),
    ])
  })
}

// The desk is open before the picture, so a slow line only delays the picture; it does not cost it.
test("Row 3061 (D13): on a first visit the picture has no limit: it is shown whenever it arrives", async t => {
  setupAppContainer(t)
  const harness = installLandscapeHarness(t, { compact: false })
  const page = firstVisit(t, "person-d13")
  await until(() => document.documentElement.dataset.terminalBoot === "ready", "the desk while the kernel has not answered")
  await act(async () => { page.answer() })
  await until(() => harness.decodes.some(d => harness.decodeSource(d).includes("catppuccin-mocha-desktop.")), "a decode of the person's picture")
  await flush(120)
  assert.equal(page.wall(), "", "not there yet")
  await act(async () => { harness.resolveAllDecodes() })
  await until(() => harness.wallSource(page.wall()).includes("catppuccin-mocha-desktop."), "the picture, late")
  assert.match(harness.wallSource(page.wall()), /catppuccin-mocha-desktop\./)
})

test("Row 3061 (D14): an answer after the look's limit, the default picture still loading: that picture is never shown", async t => {
  setupAppContainer(t)
  const harness = installLandscapeHarness(t, { compact: false })
  const limits = limitsByHand(t, lookLimit)
  const page = firstVisit(t, "person-d14", { initialLookTimeoutMs: lookLimit })
  await until(() => document.documentElement.dataset.terminalBoot === "ready", "the desk while the kernel has not answered")
  const walls: string[] = []
  const watch = new document.defaultView!.MutationObserver(() => { if (page.wall() && page.wall() !== walls.at(-1)) walls.push(harness.wallSource(page.wall())) })
  watch.observe(document.getElementById("app")!, { subtree: true, attributes: true })
  t.after(() => watch.disconnect())
  await limits.runOut(lookLimit)
  await until(() => harness.decodes.some(decode => decode.src.includes("original-desktop")), "a decode of the default picture")
  await act(async () => { page.answer() })
  await until(() => harness.decodes.some(decode => harness.decodeSource(decode).includes("catppuccin-mocha-desktop.")), "a decode of the person's picture")
  await act(async () => { harness.resolveAllDecodes() })
  await until(() => harness.wallSource(page.wall()).includes("catppuccin-mocha-desktop."), "the picture")
  await flush(20)
  assert.ok(walls.length >= 1 && walls.every(w => /catppuccin-mocha-desktop/.test(w)), `only the person's picture, never original: ${JSON.stringify(walls)}`)
})

/** A browser that knows the person's look, as on every visit after the first. */
function returnVisit(t: TestContext, who: string) {
  const storage = memoryStorage()
  storage.local.setItem(lookStorageName, lookStorageKey.serialize(builtInLook("catppuccin-mocha")))
  const data = createDataStore({ principal: who, persistence: null })
  const nav = makeNav(`k-${who}` as KernelId, data)
  let show: (look: PersonLook) => void = () => {}
  const look = browserLook(
    document.defaultView!,
    async shown => { show = shown; return { set: async () => {}, write: async () => {}, layout: async () => {}, deviceOnly: async () => {}, resetLook: async () => {} } },
    () => storage.local,
  )
  const dispose = startTerminalOs(document, {
    identity: { principal: async () => who, lastPrincipal: () => who, userId: () => who },
    storage: storage as unknown as ClientStorage,
    navigator: nav.navigator,
    data,
    look,
    ...outOfReach,
  })
  t.after(async () => { await act(async () => dispose()); await nav.navigator.close() })
  const root = document.querySelector<HTMLElement>(".terminal-os")!
  return { root, show: (look: PersonLook) => show(look), wall: () => root.style.getPropertyValue("--landscape") }
}

test("Row 3061 (D15): on a return visit a picture that is decoded when the desk opens is there from the first frame", async t => {
  setupAppContainer(t)
  const harness = installLandscapeHarness(t, { compact: false })
  preloadLandscape(document.defaultView, "catppuccin-mocha", false)
  await until(() => harness.decodes.some(d => harness.decodeSource(d).includes("catppuccin-mocha-desktop.")), "preloaded decode started")
  await act(async () => { harness.resolveAllDecodes() })
  await flush(15)
  let first: string | undefined
  const watch = new document.defaultView!.MutationObserver(() => {
    if (document.documentElement.dataset.terminalBoot === "ready") first ??= page.wall()
  })
  watch.observe(document.documentElement, { attributes: true })
  t.after(() => watch.disconnect())
  const page = returnVisit(t, "person-d15")
  await until(() => first !== undefined, "the desk")
  assert.match(harness.wallSource(first!), /catppuccin-mocha-desktop\./)
  assert.equal(harness.decodes.length, 1, "the picture was asked for once")
})

test("Row 3061 (D16): a theme picked later is painted at once, however slow its picture, which then follows cleanly", async t => {
  setupAppContainer(t)
  const harness = installLandscapeHarness(t, { compact: false })
  const page = returnVisit(t, "person-d16")
  await until(() => { harness.resolveAllDecodes(); return harness.wallSource(page.wall()).includes("catppuccin-mocha-desktop.") }, "the desk with the first picture")
  const seen: string[] = []
  const state = () => `${page.root.dataset.look} ${/(\w+)-desktop/.exec(harness.wallSource(page.wall()))?.[1] ?? "plain"}`
  const watch = new document.defaultView!.MutationObserver(() => { if (state() !== seen.at(-1)) seen.push(state()) })
  watch.observe(page.root, { attributes: true })
  t.after(() => watch.disconnect())
  await act(async () => { page.show(builtInLook("dracula")) })
  assert.equal(state(), "dracula plain", "the colours with the press")
  await until(() => harness.decodes.some(d => harness.decodeSource(d).includes("dracula-desktop.")), "dracula full decode started")
  await act(async () => { harness.resolveAllDecodes() })
  await until(() => harness.wallSource(page.wall()).includes("dracula-desktop."), "the new picture")
  await flush(20)
  assert.deepEqual(seen, ["dracula plain", "dracula dracula"])
})

/** A new browser whose look the kernel confirmed early, and a kernel that answers each document sync as `send` says. Collects the looks. */
function confirmedBrowser(t: TestContext, who: string, send: (answer: () => Promise<unknown>) => Promise<unknown>, own: string | null = "catppuccin-mocha") {
  const data = createDataStore({ principal: who, persistence: null })
  const pdKernel = new FakePersonDocKernel(`k-${who}` as KernelId)
  const seeded = writePersonDoc(newPersonDocCopy(who, "8888888888888888"), own ? [{ path: "appearance.active", value: own }] : [], 100)
  pdKernel.handle({ SyncPersonDoc: { after: 0, entries: seeded.entries.map(item => item.entry) } })
  const kernels = fakePersonDocKernels([pdKernel]).port
  const storage = memoryStorage()
  let synced: Promise<void> | undefined
  const look = browserLook(
    document.defaultView!,
    async (show, preview) => {
      const client = startPersonDoc({
        kernels: { ...kernels, send: ((kernelId, request) => send(() => kernels.send(kernelId, request))) as typeof kernels.send },
        data, resource: personDocResource, lookKit, show, preview, store: { persistence: memoryPersonDocPersistence(), assets: memoryPersonAssetStore() },
      })
      t.after(client.close)
      synced = client.initialSync
      return client
    },
    () => storage.local,
    builtInLook(own ?? "original"),
  )
  const looks: string[] = []
  look.subscribe(next => looks.push(next.theme))
  return { look, looks, synced: async () => { await look.document!(); await synced }, kept: () => storage.local.getItem(lookStorageName) }
}

test("Row 3061 (D17): a look confirmed early does not hold back a theme picked while the kernel does not answer", async t => {
  const page = confirmedBrowser(t, "person-d17", () => new Promise(() => {}))
  await flush(30)
  assert.deepEqual(page.looks, [], "the empty copy of a new browser is no look")
  await (await page.look.document!()).set([{ path: "appearance.active", value: "dracula" }])
  await until(() => page.look.current().theme === "dracula", "the picked theme")
  assert.deepEqual(page.looks, ["dracula"])
})

test("Row 3061 (D18): a look confirmed early stays when the first sync fails and is repeated", async t => {
  let tries = 0, answered = false
  const page = confirmedBrowser(t, "person-d18", async answer => {
    if (++tries === 1) throw new Error("the line is gone")
    const reply = await answer()
    answered = true
    return reply
  })
  await until(() => answered, "the repeated sync")
  await flush(30)
  assert.ok(tries > 1)
  assert.deepEqual(page.looks, [], "neither the default look nor a change back")
  assert.equal(page.look.current().theme, "catppuccin-mocha")
})

for (const own of ["catppuccin-mocha", null]) {
  test(`Row 3061 (D20, ${own ?? "never chose one"}): a look confirmed early is kept for the next visit`, async t => {
    const page = confirmedBrowser(t, `person-d20-${own}`, answer => answer(), own)
    await act(page.synced)
    await flush(30)
    assert.equal(lookStorageKey.parse(page.kept() ?? "null")?.theme, own ?? "original")
    assert.deepEqual(page.looks, [])
  })
}

test("Row 3061 (D21): a panel width set before the kernel answers changes no colours of a look confirmed early", async t => {
  const answered = deferred()
  const page = confirmedBrowser(t, "person-d21", async answer => { await answered.promise; return answer() })
  await flush(30)
  page.look.changeLayout({ kind: "field", device: "desktop", field: "panelWidth", value: "expanded" })
  await flush(30)
  answered.resolve()
  await act(page.synced)
  await flush(30)
  assert.deepEqual(page.looks, [])
})

for (const order of ["desktop-first", "phone-first"] as const) {
  test(`Row 3061 (D22, ${order}): crossing the phone breakpoint while a desktop decode is pending cancels the stale desktop commit in both completion orders`, async t => {
    setupAppContainer(t)
    const harness = installLandscapeHarness(t, { compact: false })
    const page = returnVisit(t, `person-d22-${order}`)
    await until(() => harness.decodes.some(d => /catppuccin-mocha-desktop\./.test(harness.decodeSource(d))), "desktop decode started")
    const desktopDecodes = harness.decodes.filter(d => /catppuccin-mocha-desktop/.test(harness.decodeSource(d)))

    await act(async () => { harness.setCompact(true) })
    await until(() => harness.decodes.some(d => /catppuccin-mocha-phone\./.test(harness.decodeSource(d))), "phone decode started after breakpoint change")
    const phone = harness.decodes.find(d => /catppuccin-mocha-phone\./.test(harness.decodeSource(d)))!

    if (order === "desktop-first") {
      await act(async () => { for (const d of desktopDecodes) d.gate.resolve() })
      await flush(25)
      assert.equal(page.wall(), "", "stale desktop decode neither paints nor cancels the phone reload")
      await act(async () => { phone.gate.resolve() })
    } else {
      await act(async () => { phone.gate.resolve() })
      await until(() => /catppuccin-mocha-phone\./.test(harness.wallSource(page.wall())), "phone wallpaper committed")
      await act(async () => { for (const d of desktopDecodes) d.gate.resolve() })
      await flush(25)
    }

    await until(() => /catppuccin-mocha-phone\./.test(harness.wallSource(page.wall())), "final phone wallpaper")
    assert.match(harness.wallSource(page.wall()), /catppuccin-mocha-phone\./)
  })
}

test("Row 3061 (D23): turning on reduced transparency while a wallpaper decode is pending prevents the late decode from repainting", async t => {
  setupAppContainer(t)
  const harness = installLandscapeHarness(t, { compact: false })
  const page = returnVisit(t, "person-d23")
  await until(() => harness.decodes.some(d => /catppuccin-mocha-desktop\./.test(harness.decodeSource(d))), "desktop decode started")
  const desktopDecodes = harness.decodes.filter(d => /catppuccin-mocha-desktop/.test(harness.decodeSource(d)))

  await act(async () => { harness.setReducedTransparency(true) })
  await flush(20)
  await act(async () => { for (const d of desktopDecodes) d.gate.resolve() })
  await flush(30)
  assert.equal(page.wall(), "", "late desktop decode must not repaint after reduced transparency turns on")
})

test("Row 3061 (D24): preloaded wallpaper sets --landscape before reveal, but holds frost blur and offline cache warm until after reveal paints", async t => {
  setupAppContainer(t)
  const harness = installLandscapeHarness(t, { compact: false })
  const view = document.defaultView!
  const originalCreateElement = document.createElement.bind(document)
  const originalGetComputedStyle = view.getComputedStyle.bind(view)
  let canvasCalls = 0
  let cacheOpenCalls = 0

  Object.defineProperty(view, "caches", {
    configurable: true,
    writable: true,
    value: {
      open: async () => {
        cacheOpenCalls += 1
        return { match: async () => ({ ok: true }), put: async () => {} }
      },
    },
  })
  const origCreate = document.createElement
  document.createElement = ((tag: string, options?: ElementCreationOptions) => {
    const el = originalCreateElement(tag, options)
    if (tag.toLowerCase() === "canvas") {
      canvasCalls += 1
      Object.defineProperty(el, "getContext", {
        configurable: true,
        value: () => ({ filter: "none", drawImage() {} }),
      })
      Object.defineProperty(el, "toBlob", {
        configurable: true,
        value: (cb: (blob: Blob | null) => void) => cb(new Blob([new Uint8Array([1, 2, 3])], { type: "image/png" })),
      })
    }
    return el
  }) as typeof document.createElement
  view.getComputedStyle = ((el: Element, pseudo?: string | null) => {
    const base = originalGetComputedStyle(el, pseudo)
    if ((el as HTMLElement).classList?.contains("terminal-os")) {
      return new Proxy(base, {
        get(target, prop, receiver) {
          if (prop === "getPropertyValue") {
            return (name: string) => name === "--frost" ? "blur(12px)" : target.getPropertyValue(name)
          }
          return Reflect.get(target, prop, receiver)
        },
      })
    }
    return base
  }) as typeof view.getComputedStyle
  t.after(() => {
    document.createElement = origCreate
    view.getComputedStyle = originalGetComputedStyle
  })

  preloadLandscape(view, "catppuccin-mocha", false)
  await until(() => harness.decodes.some(d => /catppuccin-mocha-desktop\./.test(harness.decodeSource(d))), "preloaded desktop decode started")
  await act(async () => { harness.resolveAllDecodes() })
  await flush(15)

  const principalGate = deferred<string>()
  const storage = memoryStorage()
  const data = createDataStore({ principal: "person-d24", persistence: null })
  const nav = makeNav("k-d24" as KernelId, data)
  const look: TerminalOsOptions["look"] = {
    current: () => builtInLook("catppuccin-mocha"),
    subscribe: () => () => {},
    changeLayout: () => {},
    reset: () => {},
    document: () => new Promise(() => {}),
    known: true,
    settled: () => Promise.resolve(),
  }
  const dispose = startTerminalOs(document, {
    identity: { principal: () => principalGate.promise, lastPrincipal: () => "person-d24", userId: () => "person-d24" },
    storage: storage as unknown as ClientStorage,
    navigator: nav.navigator,
    data,
    look,
    ...outOfReach,
  })
  t.after(async () => { await act(async () => dispose()); await nav.navigator.close() })

  await flush(30)
  const root = document.querySelector<HTMLElement>(".terminal-os")!
  assert.notEqual(document.documentElement.dataset.terminalBoot, "ready", "still hidden while identity is pending")
  assert.equal(root.dataset.look, "catppuccin-mocha", "confirmed dark look painted before reveal")
  assert.match(harness.wallSource(root.style.getPropertyValue("--landscape")), /catppuccin-mocha-desktop\./, "preloaded wallpaper already set before reveal")
  assert.equal(canvasCalls, 0, "frost blur canvas must NOT run before first reveal")
  assert.equal(cacheOpenCalls, 0, "offline cache warm must NOT run before first reveal")

  await act(async () => { principalGate.resolve("person-d24") })
  await until(() => document.documentElement.dataset.terminalBoot === "ready", "shell revealed")
  await until(() => canvasCalls >= 1 && cacheOpenCalls >= 1, "post-paint frost and cache warm run once after reveal")
  assert.equal(canvasCalls, 1, "frost blur canvas ran once after reveal")
  assert.equal(cacheOpenCalls, 1, "offline cache warm ran once after reveal")
})

for (const hiddenAtReveal of [true, false] as const) {
  test(`Row 3061 (D25, hiddenAtReveal=${hiddenAtReveal}): window opened in background or without rAF still runs frost blur and offline cache warm`, async t => {
    setupAppContainer(t)
    const harness = installLandscapeHarness(t, { compact: false })
    const view = document.defaultView!
    const originalCreateElement = document.createElement.bind(document)
    const originalGetComputedStyle = view.getComputedStyle.bind(view)
    const originalHidden = Object.getOwnPropertyDescriptor(document, "hidden")
    let canvasCalls = 0
    let cacheOpenCalls = 0

    // Simulate a background tab where requestAnimationFrame never fires.
    const neverRaf = (() => 1) as unknown as typeof requestAnimationFrame
    const noopCancel = () => {}
    view.requestAnimationFrame = neverRaf
    view.cancelAnimationFrame = noopCancel
    globalThis.requestAnimationFrame = neverRaf
    globalThis.cancelAnimationFrame = noopCancel
    Object.defineProperty(document, "hidden", { configurable: true, get: () => hiddenAtReveal })

    Object.defineProperty(view, "caches", {
      configurable: true,
      writable: true,
      value: {
        open: async () => {
          cacheOpenCalls += 1
          return { match: async () => ({ ok: true }), put: async () => {} }
        },
      },
    })
    const origCreate = document.createElement
    document.createElement = ((tag: string, options?: ElementCreationOptions) => {
      const el = originalCreateElement(tag, options)
      if (tag.toLowerCase() === "canvas") {
        canvasCalls += 1
        Object.defineProperty(el, "getContext", {
          configurable: true,
          value: () => ({ filter: "none", drawImage() {} }),
        })
        Object.defineProperty(el, "toBlob", {
          configurable: true,
          value: (cb: (blob: Blob | null) => void) => cb(new Blob([new Uint8Array([1, 2, 3])], { type: "image/png" })),
        })
      }
      return el
    }) as typeof document.createElement
    view.getComputedStyle = ((el: Element, pseudo?: string | null) => {
      const base = originalGetComputedStyle(el, pseudo)
      if ((el as HTMLElement).classList?.contains("terminal-os")) {
        return new Proxy(base, {
          get(target, prop, receiver) {
            if (prop === "getPropertyValue") {
              return (name: string) => name === "--frost" ? "blur(12px)" : target.getPropertyValue(name)
            }
            return Reflect.get(target, prop, receiver)
          },
        })
      }
      return base
    }) as typeof view.getComputedStyle
    t.after(() => {
      document.createElement = origCreate
      view.getComputedStyle = originalGetComputedStyle
      if (originalHidden) Object.defineProperty(document, "hidden", originalHidden)
      else delete (document as unknown as Record<string, unknown>).hidden
    })

    preloadLandscape(view, "catppuccin-mocha", false)
    await until(() => harness.decodes.some(d => /catppuccin-mocha-desktop\./.test(harness.decodeSource(d))), "preloaded desktop decode started")
    await act(async () => { harness.resolveAllDecodes() })
    await flush(15)

    const storage = memoryStorage()
    const data = createDataStore({ principal: `person-d25-${hiddenAtReveal}`, persistence: null })
    const nav = makeNav(`k-d25-${hiddenAtReveal}` as KernelId, data)
    const look: TerminalOsOptions["look"] = {
      current: () => builtInLook("catppuccin-mocha"),
      subscribe: () => () => {},
      changeLayout: () => {},
      reset: () => {},
      document: () => new Promise(() => {}),
      known: true,
      settled: () => Promise.resolve(),
    }
    const dispose = startTerminalOs(document, {
      identity: { principal: async () => `person-d25-${hiddenAtReveal}`, lastPrincipal: () => `person-d25-${hiddenAtReveal}`, userId: () => `person-d25-${hiddenAtReveal}` },
      storage: storage as unknown as ClientStorage,
      navigator: nav.navigator,
      data,
      look,
      ...outOfReach,
    })
    t.after(async () => { await act(async () => dispose()); await nav.navigator.close() })

    await until(() => document.documentElement.dataset.terminalBoot === "ready", "shell revealed")
    await until(() => canvasCalls >= 1 && cacheOpenCalls >= 1, "frost blur and cache warm ran in background without rAF")
    assert.equal(canvasCalls, 1, "frost blur ran once without rAF")
    assert.equal(cacheOpenCalls, 1, "offline cache warm ran once without rAF")
  })
}

test("Row 3061 (D26): stored look is scoped to its owner principal (never leaks another person's look or picture) and damaged stored values count as absent", async () => {
  const view = document.defaultView!
  const makeMemLs = (initial: Record<string, string>) => {
    const map = new Map(Object.entries(initial))
    return {
      getItem: (k: string) => map.get(k) ?? null,
      setItem: (k: string, v: string) => { map.set(k, v) },
      removeItem: (k: string) => { map.delete(k) },
    }
  }
  const neverStart = () => new Promise<never>(() => {})
  const personALook: PersonLook = {
    ...builtInLook("catppuccin-mocha"),
    background: { sha256: "a".repeat(64), size: 1234, type: "image/webp" },
  }

  // 1. Person B opening after Person A must NOT see Person A's dark look or custom background picture.
  const lsCross = makeMemLs({
    [lookStorageName]: lookStorageKey.serialize(personALook),
    [lookOwnerStorageName]: "person-a",
  })
  const lookB = browserLook(view, neverStart, () => lsCross, undefined, "person-b")
  assert.equal(lookB.known, false, "Person A's stored look does not count as known for Person B")
  assert.equal(lookB.current().theme, "original", "Person B starts on plain default instead of Person A's theme")
  assert.equal(lookB.current().background, undefined, "Person B never receives Person A's background picture")
  assert.equal(lsCross.getItem(lookStorageName), null, "Person A's stale look was cleared from storage")
  assert.equal(lsCross.getItem(lookOwnerStorageName), null, "Person A's stale owner mark was cleared from storage")

  // 2. Un-owned stored look (missing owner key) also counts as absent when principal is known.
  const lsUnowned = makeMemLs({ [lookStorageName]: lookStorageKey.serialize(personALook) })
  const lookUnowned = browserLook(view, neverStart, () => lsUnowned, undefined, "person-b")
  assert.equal(lookUnowned.known, false, "un-owned stored look does not count as known")
  assert.equal(lookUnowned.current().theme, "original")
  assert.equal(lookUnowned.current().background, undefined)
  assert.equal(lsUnowned.getItem(lookStorageName), null)

  // 3. Damaged stored JSON counts as absent and is cleared.
  for (const broken of ["{not-json", JSON.stringify({ theme: "not-a-theme" })]) {
    const lsBroken = makeMemLs({ [lookStorageName]: broken, [lookOwnerStorageName]: "person-b" })
    const lookBroken = browserLook(view, neverStart, () => lsBroken, undefined, "person-b")
    assert.equal(lookBroken.known, false, "damaged stored look counts as absent")
    assert.equal(lookBroken.current().theme, "original")
    assert.equal(lsBroken.getItem(lookStorageName), null)
  }

  // 4. Same person returning keeps their stored look and picture immediately.
  const lsSame = makeMemLs({
    [lookStorageName]: lookStorageKey.serialize(personALook),
    [lookOwnerStorageName]: "person-a",
  })
  const lookA = browserLook(view, neverStart, () => lsSame, undefined, "person-a")
  assert.equal(lookA.known, true, "same person returning gets stored look immediately")
  assert.equal(lookA.current().theme, "catppuccin-mocha")
  assert.deepEqual(lookA.current().background, personALook.background)
})

test("Row 3061 (D27): desktop top bar keeps usage signs right of Desks, defers fresh-visit paint until usage settles, and reserves main's 3-slot room if usage exceeds 800 ms fail-open", async t => {
  // 1. First visit (no cached provider usage): marks the bar data-providers-pending="true" until usage settles
  //    so Machine chip/Desks/pending slots stay hidden until final x is known, and keeps ProviderUsage right of Desks.
  //    If usage still has not arrived after the 800 ms fail-open cap, the bar reveals main's 3-slot placeholder room
  //    so 3 arriving providers cause 0 px shift (never worse than main).
  setupAppContainer(t)
  installLandscapeHarness(t, { compact: false })
  const freshStorage = memoryStorage()
  const freshWho = "person-d27-first"
  const freshData = createDataStore({ principal: freshWho, persistence: null })
  const freshNav = makeNav("k-d27-first" as KernelId, freshData)
  const freshGate = deferred<string>()
  const look: TerminalOsOptions["look"] = {
    current: () => builtInLook("original"),
    subscribe: () => () => {},
    changeLayout: () => {},
    reset: () => {},
    document: () => new Promise(() => {}),
    known: true,
    settled: () => Promise.resolve(),
  }
  const disposeFresh = startTerminalOs(document, {
    identity: { principal: () => freshGate.promise, lastPrincipal: () => null, userId: () => freshWho },
    storage: freshStorage as unknown as ClientStorage,
    navigator: freshNav.navigator,
    data: freshData,
    look,
    ...outOfReach,
  })
  t.after(async () => { freshGate.resolve(freshWho); await act(async () => disposeFresh()); await freshNav.navigator.close() })

  await until(() => document.querySelector(".system-bar .system-providers.pending") !== null, "first visit pending group")
  const freshBar = document.querySelector<HTMLElement>(".system-bar")!
  assert.equal(
    freshBar.dataset.providersPending,
    "true",
    "first visit marks bar pending until initial provider usage settles so Machine chip and Desks do not paint early and jump",
  )
  const freshProviders = document.querySelector<HTMLElement>(".system-bar .system-providers")!
  const freshDesks = document.querySelector<HTMLElement>(".system-bar .desks-button")!
  assert.ok(
    Boolean(freshDesks.compareDocumentPosition(freshProviders) & document.defaultView!.Node.DOCUMENT_POSITION_FOLLOWING),
    "provider usage stays right of Desks so Machine chip and status width changes never move usage signs",
  )
  // After the 800 ms fail-open timeout with usage still pending, the bar reveals main's 3-slot room (no worse than main).
  await until(() => freshBar.dataset.providersPending === undefined, "fail-open clears data-providers-pending after 800 ms")
  assert.equal(
    document.querySelectorAll(".system-bar .system-providers.pending .provider-slot").length,
    3,
    "after 800 ms fail-open with usage still unknown, pending group keeps main's 3-slot placeholder room",
  )

  await act(async () => disposeFresh())
  await freshNav.navigator.close()

  // 2. Return visit (cached 3 providers in storage, session still loading): renders all 3 cached providers immediately
  //    using shellPrincipal with data-providers-pending absent.
  const returnWho = "person-d27-return"
  const returnStorage = memoryStorage()
  const makeAccount = (provider: string, label: string) => ({
    provider,
    profile_id: "default",
    label,
    account_id: `acct-${provider}-1`,
    auth_state: "authenticated",
    services: [],
    usage: { availability: "available", meters: [] },
  })
  returnStorage.values.set(
    `chariox.os.v1.provider-usage:${encodeURIComponent(returnWho)}`,
    JSON.stringify({
      principal: returnWho,
      kernels: [{
        id: "k-d27-return",
        name: "Machine",
        accounts: [
          makeAccount("claude", "Claude"),
          makeAccount("codex", "Codex"),
          makeAccount("opencode", "OpenCode"),
        ],
      }],
    }),
  )
  const returnData = createDataStore({ principal: returnWho, persistence: null })
  const returnNav = makeNav("k-d27-return" as KernelId, returnData)
  const returnGate = deferred<string>()
  const disposeReturn = startTerminalOs(document, {
    identity: { principal: () => returnGate.promise, lastPrincipal: () => returnWho, userId: () => returnWho },
    storage: returnStorage as unknown as ClientStorage,
    navigator: returnNav.navigator,
    data: returnData,
    look,
    ...outOfReach,
  })
  t.after(async () => { returnGate.resolve(returnWho); await act(async () => disposeReturn()); await returnNav.navigator.close() })

  await until(() => document.querySelector(".system-bar .system-providers") !== null, "return visit system providers rendered")
  assert.equal(
    document.querySelector<HTMLElement>(".system-bar")?.dataset.providersPending,
    undefined,
    "return visit with cached providers must not defer Machine chip / Desks",
  )
  assert.equal(
    document.querySelector(".system-bar .system-providers.pending"),
    null,
    "return visit must not fall back to pending while session.principal is loading",
  )
  assert.equal(
    document.querySelectorAll(".system-bar .system-providers .provider-slot").length,
    3,
    "return visit renders all 3 cached provider slots immediately",
  )
  const returnProviders = document.querySelector<HTMLElement>(".system-bar .system-providers")!
  const returnDesks = document.querySelector<HTMLElement>(".system-bar .desks-button")!
  assert.ok(
    Boolean(returnDesks.compareDocumentPosition(returnProviders) & document.defaultView!.Node.DOCUMENT_POSITION_FOLLOWING),
    "return visit provider usage stays right of Desks",
  )

  await act(async () => { returnGate.resolve(returnWho) })
  await until(() => document.querySelector("[data-prompt-input]") !== null, "session ready")
  assert.equal(
    document.querySelectorAll(".system-bar .system-providers .provider-slot").length,
    3,
    "provider slot count stays 3 after session becomes ready",
  )
})

test("Row 3061 (D28): uncached wallpaper waits until after first reveal so it never contends with boot bundles, then fetches without low priority, while browser-cached wallpaper paints before reveal", async t => {
  // 1. Empty browser cache: preloadLandscape({ cacheOnly: true }) and pre-reveal startTerminalOs
  //    must issue ZERO network wallpaper requests before data-terminal-boot="ready".
  setupAppContainer(t)
  const harness = installLandscapeHarness(t, { compact: false })
  const view = document.defaultView!
  preloadLandscape(view, "catppuccin-mocha", false, { cacheOnly: true })
  await flush(15)
  assert.equal(harness.decodes.length, 0, "cacheOnly preload on empty cache must NOT start network decode")
  assert.equal(harness.fetchedUrls.length, 0, "cacheOnly preload on empty cache must NOT fetch over network")
  const emptyStorage = memoryStorage()
  const principalGate = deferred<string>()
  const data = createDataStore({ principal: "person-d28-empty", persistence: null })
  const nav = makeNav("k-d28-empty" as KernelId, data)
  const look: TerminalOsOptions["look"] = {
    current: () => builtInLook("catppuccin-mocha"),
    subscribe: () => () => {},
    changeLayout: () => {},
    reset: () => {},
    document: () => new Promise(() => {}),
    known: true,
    settled: () => Promise.resolve(),
  }
  const dispose = startTerminalOs(document, {
    identity: { principal: () => principalGate.promise, lastPrincipal: () => "person-d28-empty", userId: () => "person-d28-empty" },
    storage: emptyStorage as unknown as ClientStorage,
    navigator: nav.navigator,
    data,
    look,
    ...outOfReach,
  })
  t.after(async () => { principalGate.resolve("person-d28-empty"); await act(async () => dispose()); await nav.navigator.close() })

  await flush(30)
  assert.notEqual(document.documentElement.dataset.terminalBoot, "ready", "shell still waiting for boot reveal")
  assert.equal(harness.decodes.length, 0, "uncached wallpaper must NOT start network decode before reveal")
  assert.equal(harness.fetchedUrls.length, 0, "uncached wallpaper must NOT issue any network request before reveal")

  await act(async () => { principalGate.resolve("person-d28-empty") })
  await until(() => document.documentElement.dataset.terminalBoot === "ready", "shell revealed")
  await until(() => harness.decodes.some(d => /catppuccin-mocha-desktop\./.test(harness.decodeSource(d))), "network wallpaper decode starts after reveal")
  const fullFetch = harness.fetchCalls.find(c => /catppuccin-mocha-desktop\./.test(c.url))!
  assert.notEqual(fullFetch.priority, "low", "post-reveal visible wallpaper must not be downgraded to low fetch priority")
  await act(async () => { harness.resolveAllDecodes() })
  const root = document.querySelector<HTMLElement>(".terminal-os")!
  await until(() => /catppuccin-mocha-desktop\./.test(harness.wallSource(root.style.getPropertyValue("--landscape"))), "wallpaper committed after reveal")

  await act(async () => dispose())
  await nav.navigator.close()

  // 2. Warm browser Cache Storage: wallpaper decodes locally (0 network URLs) and paints before reveal.
  setupAppContainer(t)
  const cachedHarness = installLandscapeHarness(t, { compact: false })
  const webpBytes = new Uint8Array([0x52, 0x49, 0x46, 0x46, 0x00, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50])
  Object.defineProperty(view, "caches", {
    configurable: true,
    writable: true,
    value: {
      open: async (name: string) => ({
        match: async (path: string) => name === "chariox-landscapes-v1" && /catppuccin-mocha-desktop/.test(path)
          ? { ok: true, blob: async () => new Blob([webpBytes], { type: "image/webp" }) }
          : undefined,
        put: async () => {},
      }),
    },
  })
  const cachedGate = deferred<string>()
  const cachedData = createDataStore({ principal: "person-d28-cached", persistence: null })
  const cachedNav = makeNav("k-d28-cached" as KernelId, cachedData)
  const disposeCached = startTerminalOs(document, {
    identity: { principal: () => cachedGate.promise, lastPrincipal: () => "person-d28-cached", userId: () => "person-d28-cached" },
    storage: memoryStorage() as unknown as ClientStorage,
    navigator: cachedNav.navigator,
    data: cachedData,
    look,
    ...outOfReach,
  })
  t.after(async () => { cachedGate.resolve("person-d28-cached"); await act(async () => disposeCached()); await cachedNav.navigator.close() })

  await until(() => cachedHarness.decodes.some(d => d.src.startsWith("blob:")), "cached wallpaper decodes locally before reveal")
  assert.ok(cachedHarness.fetchedUrls.every(u => u.startsWith("blob:")), "warm Cache Storage must never fetch wallpaper over network before reveal")
  await act(async () => { cachedHarness.resolveAllDecodes() })
  const cachedRoot = document.querySelector<HTMLElement>(".terminal-os")!
  await until(() => cachedRoot.style.getPropertyValue("--landscape").includes("blob:test-landscape-"), "cached wallpaper painted before reveal")
  assert.notEqual(document.documentElement.dataset.terminalBoot, "ready", "cached wallpaper painted while shell is still pre-reveal")
  await act(async () => { cachedGate.resolve("person-d28-cached") })
  await until(() => document.documentElement.dataset.terminalBoot === "ready", "cached shell revealed")
  await act(async () => disposeCached())
  await cachedNav.navigator.close()

  // 3. Warm browser Cache Storage + cacheOnly preloadLandscape before mount: decoded synchronously on Frame 0 with 0 network URLs.
  setupAppContainer(t)
  const preloadedHarness = installLandscapeHarness(t, { compact: false })
  Object.defineProperty(view, "caches", {
    configurable: true,
    writable: true,
    value: {
      open: async (name: string) => ({
        match: async (path: string) => name === "chariox-landscapes-v1" && /catppuccin-mocha-desktop/.test(path)
          ? { ok: true, blob: async () => new Blob([webpBytes], { type: "image/webp" }) }
          : undefined,
        put: async () => {},
      }),
    },
  })
  preloadLandscape(view, "catppuccin-mocha", false, { cacheOnly: true })
  await until(() => preloadedHarness.decodes.some(d => d.src.startsWith("blob:")), "cacheOnly preload decoded from Cache Storage")
  await act(async () => { preloadedHarness.resolveAllDecodes() })
  await flush(15)
  assert.ok(preloadedHarness.fetchedUrls.every(u => u.startsWith("blob:")), "cacheOnly preload never touched network")
  const syncGate = deferred<string>()
  const syncData = createDataStore({ principal: "person-d28-sync", persistence: null })
  const syncNav = makeNav("k-d28-sync" as KernelId, syncData)
  const disposeSync = startTerminalOs(document, {
    identity: { principal: () => syncGate.promise, lastPrincipal: () => "person-d28-sync", userId: () => "person-d28-sync" },
    storage: memoryStorage() as unknown as ClientStorage,
    navigator: syncNav.navigator,
    data: syncData,
    look,
    ...outOfReach,
  })
  t.after(async () => { syncGate.resolve("person-d28-sync"); await act(async () => disposeSync()); await syncNav.navigator.close() })
  const syncRoot = document.querySelector<HTMLElement>(".terminal-os")!
  assert.match(syncRoot.style.getPropertyValue("--landscape"), /^url\("blob:test-landscape-/, "cacheOnly preloaded wallpaper painted synchronously before reveal")
  assert.equal(preloadedHarness.decodes.length, 1, "decoded once from Cache Storage")
  await act(async () => { syncGate.resolve("person-d28-sync") })
  await until(() => document.documentElement.dataset.terminalBoot === "ready", "sync shell revealed")
})

test("Row 3061 (D29): pre-reveal cache miss from width change or look change is remembered and fetched once right after reveal", async t => {
  const webpBytes = new Uint8Array([0x52, 0x49, 0x46, 0x46, 0x00, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50])
  const desktopOnlyCache = {
    open: async (name: string) => ({
      match: async (path: string) => name === "chariox-landscapes-v1" && /catppuccin-mocha-desktop/.test(path)
        ? { ok: true, blob: async () => new Blob([webpBytes], { type: "image/webp" }) }
        : undefined,
      put: async () => {},
    }),
  }

  // 1. Width change before reveal: desktop crop in cache, narrowed to phone before reveal, phone crop not in cache.
  setupAppContainer(t)
  const widthHarness = installLandscapeHarness(t, { compact: false })
  const view = document.defaultView!
  Object.defineProperty(view, "caches", { configurable: true, writable: true, value: desktopOnlyCache })
  const widthGate = deferred<string>()
  const widthData = createDataStore({ principal: "person-d29-width", persistence: null })
  const widthNav = makeNav("k-d29-width" as KernelId, widthData)
  const widthLook: TerminalOsOptions["look"] = {
    current: () => builtInLook("catppuccin-mocha"),
    subscribe: () => () => {},
    changeLayout: () => {},
    reset: () => {},
    document: () => new Promise(() => {}),
    known: true,
    settled: () => Promise.resolve(),
  }
  const disposeWidth = startTerminalOs(document, {
    identity: { principal: () => widthGate.promise, lastPrincipal: () => "person-d29-width", userId: () => "person-d29-width" },
    storage: memoryStorage() as unknown as ClientStorage,
    navigator: widthNav.navigator,
    data: widthData,
    look: widthLook,
    ...outOfReach,
  })
  t.after(async () => { widthGate.resolve("person-d29-width"); await act(async () => disposeWidth()); await widthNav.navigator.close() })

  await until(() => widthHarness.decodes.some(d => d.src.startsWith("blob:")), "desktop crop decoded from cache pre-reveal")
  await act(async () => { widthHarness.resolveAllDecodes() })
  const widthRoot = document.querySelector<HTMLElement>(".terminal-os")!
  await until(() => widthRoot.style.getPropertyValue("--landscape").includes("blob:test-landscape-"), "desktop crop painted pre-reveal")
  assert.notEqual(document.documentElement.dataset.terminalBoot, "ready", "still pre-reveal")

  await act(async () => { widthHarness.setCompact(true) })
  await flush(30)
  assert.equal(widthRoot.style.getPropertyValue("--landscape"), "", "desktop crop cleared on phone width before reveal")
  assert.ok(widthHarness.fetchedUrls.every(u => u.startsWith("blob:")), "no network fetch for uncached phone crop before reveal")

  await act(async () => { widthGate.resolve("person-d29-width") })
  await until(() => document.documentElement.dataset.terminalBoot === "ready", "width-change shell revealed")
  await until(() => widthHarness.decodes.some(d => /catppuccin-mocha-phone\./.test(widthHarness.decodeSource(d))), "uncached phone crop fetched once after reveal")
  const phoneFetches = widthHarness.fetchCalls.filter(c => /catppuccin-mocha-phone\./.test(c.url))
  assert.equal(phoneFetches.length, 1, "phone crop fetched exactly once after reveal")
  assert.notEqual(phoneFetches[0]!.priority, "low", "post-reveal visible phone crop must not use low fetch priority")
  await act(async () => { widthHarness.resolveAllDecodes() })
  await until(() => /catppuccin-mocha-phone\./.test(widthHarness.wallSource(widthRoot.style.getPropertyValue("--landscape"))), "phone wallpaper painted after reveal")

  await act(async () => disposeWidth())
  await widthNav.navigator.close()

  // 2. Changed look (+ width change) before reveal: cached desktop -> uncached dracula -> narrowed to phone -> reveal fetches only dracula-phone once.
  setupAppContainer(t)
  const lookHarness = installLandscapeHarness(t, { compact: false })
  Object.defineProperty(view, "caches", { configurable: true, writable: true, value: desktopOnlyCache })
  const lookGate = deferred<string>()
  const lookData = createDataStore({ principal: "person-d29-look", persistence: null })
  const lookNav = makeNav("k-d29-look" as KernelId, lookData)
  let currentLook = builtInLook("catppuccin-mocha")
  const listeners = new Set<(next: PersonLook) => void>()
  const switchLook: TerminalOsOptions["look"] = {
    current: () => currentLook,
    subscribe: listener => { listeners.add(listener); return () => { listeners.delete(listener) } },
    changeLayout: () => {},
    reset: () => {},
    document: () => new Promise(() => {}),
    known: true,
    settled: () => Promise.resolve(),
  }
  const disposeLook = startTerminalOs(document, {
    identity: { principal: () => lookGate.promise, lastPrincipal: () => "person-d29-look", userId: () => "person-d29-look" },
    storage: memoryStorage() as unknown as ClientStorage,
    navigator: lookNav.navigator,
    data: lookData,
    look: switchLook,
    ...outOfReach,
  })
  t.after(async () => { lookGate.resolve("person-d29-look"); await act(async () => disposeLook()); await lookNav.navigator.close() })

  await until(() => lookHarness.decodes.some(d => d.src.startsWith("blob:")), "initial cached desktop crop decoded pre-reveal")
  await act(async () => { lookHarness.resolveAllDecodes() })
  const lookRoot = document.querySelector<HTMLElement>(".terminal-os")!
  await until(() => lookRoot.style.getPropertyValue("--landscape").includes("blob:test-landscape-"), "initial cached desktop crop painted pre-reveal")

  await act(async () => {
    currentLook = builtInLook("dracula")
    for (const listener of listeners) listener(currentLook)
  })
  await flush(25)
  assert.equal(lookRoot.dataset.look, "dracula", "switched theme tokens painted immediately pre-reveal")
  assert.equal(lookRoot.style.getPropertyValue("--landscape"), "", "old cached wall cleared on uncached theme switch pre-reveal")
  assert.ok(lookHarness.fetchedUrls.every(u => u.startsWith("blob:")), "no network fetch for uncached switched theme before reveal")

  await act(async () => { lookHarness.setCompact(true) })
  await flush(25)
  assert.ok(lookHarness.fetchedUrls.every(u => u.startsWith("blob:")), "no network fetch after pre-reveal look + width change")

  await act(async () => { lookGate.resolve("person-d29-look") })
  await until(() => document.documentElement.dataset.terminalBoot === "ready", "look-change shell revealed")
  await until(() => lookHarness.decodes.some(d => /dracula-phone\./.test(lookHarness.decodeSource(d))), "dracula-phone fetched after reveal")
  const fullFetches = lookHarness.fetchCalls.filter(c => !c.url.includes("-preview."))
  assert.equal(fullFetches.length, 1, "only the then-current sharp picture (dracula-phone) is fetched once after reveal")
  assert.match(fullFetches[0]!.url, /dracula-phone\./)
  assert.notEqual(fullFetches[0]!.priority, "low", "visible post-reveal switched theme must not use low fetch priority")
  await act(async () => { lookHarness.resolveAllDecodes() })
  await until(() => /dracula-phone\./.test(lookHarness.wallSource(lookRoot.style.getPropertyValue("--landscape"))), "dracula-phone wallpaper painted after reveal")
})

test("Row 3061 (D30): uncached look shows preview right after reveal then sharp full in ONE download, cached full skips preview, late preview never replaces sharp, and look/width change drops both", async t => {
  const webpBytes = new Uint8Array([0x52, 0x49, 0x46, 0x46, 0x02, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50])
  const makeMemoryCache = (initial: Record<string, Blob> = {}) => {
    const map = new Map<string, Blob>(Object.entries(initial))
    const puts: string[] = []
    return {
      map,
      puts,
      caches: {
        open: async (name: string) => ({
          match: async (path: string) => {
            if (name !== "chariox-landscapes-v1") return undefined
            for (const [k, blob] of map) {
              if (path === k || path.endsWith(k)) return { ok: true, blob: async () => blob }
            }
            return undefined
          },
          put: async (path: string, response: Response) => {
            puts.push(path)
            const blob = await response.blob()
            map.set(path, blob)
          },
        }),
      },
    }
  }

  // (1) Preview after reveal + ONE download of sharp full (same bytes shown and stored in Cache Storage).
  setupAppContainer(t)
  const h1 = installLandscapeHarness(t, { compact: true })
  const view = document.defaultView!
  const mem1 = makeMemoryCache()
  Object.defineProperty(view, "caches", { configurable: true, writable: true, value: mem1.caches })
  const fullGate1 = deferred<void>()
  h1.fetchGates.set("catppuccin-mocha-phone.", fullGate1)
  const gate1 = deferred<string>()
  const data1 = createDataStore({ principal: "person-d30-1", persistence: null })
  const nav1 = makeNav("k-d30-1" as KernelId, data1)
  const lookMocha: TerminalOsOptions["look"] = {
    current: () => builtInLook("catppuccin-mocha"),
    subscribe: () => () => {},
    changeLayout: () => {},
    reset: () => {},
    document: () => new Promise(() => {}),
    known: true,
    settled: () => Promise.resolve(),
  }
  const dispose1 = startTerminalOs(document, {
    identity: { principal: () => gate1.promise, lastPrincipal: () => "person-d30-1", userId: () => "person-d30-1" },
    storage: memoryStorage() as unknown as ClientStorage,
    navigator: nav1.navigator,
    data: data1,
    look: lookMocha,
    ...outOfReach,
  })
  t.after(async () => { fullGate1.resolve(); gate1.resolve("person-d30-1"); await act(async () => dispose1()); await nav1.navigator.close() })

  await flush(30)
  assert.notEqual(document.documentElement.dataset.terminalBoot, "ready", "still pre-reveal")
  assert.equal(h1.fetchCalls.length, 0, "zero network requests before reveal")
  assert.equal(h1.decodes.length, 0, "zero decodes before reveal")

  await act(async () => { gate1.resolve("person-d30-1") })
  await until(() => document.documentElement.dataset.terminalBoot === "ready", "revealed")
  await until(() => h1.decodes.some(d => h1.blobSources.get(d.src)?.includes("catppuccin-mocha-phone-preview.")), "preview decode starts right after reveal while full is still in flight")
  await act(async () => { h1.resolveAllDecodes() })
  const root1 = document.querySelector<HTMLElement>(".terminal-os")!
  await until(() => h1.wallSource(root1.style.getPropertyValue("--landscape")).includes("catppuccin-mocha-phone-preview."), "preview paints right after reveal")

  // Release full crop: sharp picture replaces preview, and full is downloaded ONCE (never re-fetched for cache).
  await act(async () => { fullGate1.resolve() })
  await until(() => h1.decodes.some(d => h1.blobSources.get(d.src)?.includes("catppuccin-mocha-phone.")), "full decode starts")
  await act(async () => { h1.resolveAllDecodes() })
  await until(() => h1.wallSource(root1.style.getPropertyValue("--landscape")).includes("catppuccin-mocha-phone."), "sharp picture replaces preview")
  await flush(40)
  const fullReqs1 = h1.fetchedUrls.filter(u => /catppuccin-mocha-phone\./.test(u))
  assert.equal(fullReqs1.length, 1, `sharp picture must be downloaded exactly once (saw ${JSON.stringify(fullReqs1)})`)
  assert.notEqual(h1.fetchCalls.find(c => /catppuccin-mocha-phone\./.test(c.url))?.priority, "low", "visible sharp picture must not use low fetch priority")
  assert.ok(mem1.puts.some(p => /catppuccin-mocha-phone\./.test(p)), "same downloaded bytes are stored in Cache Storage")
  await act(async () => dispose1())
  await nav1.navigator.close()

  // (2) Stored full picture in Cache Storage: paints at once, NO preview requested or decoded.
  setupAppContainer(t)
  const h2 = installLandscapeHarness(t, { compact: true })
  const storedBlob = new Blob([webpBytes], { type: "image/webp" })
  ;(storedBlob as Blob & { __testSourceUrl?: string }).__testSourceUrl = "cached:catppuccin-mocha-phone"
  const mem2 = makeMemoryCache({ "catppuccin-mocha-phone.f40a6859fe992053.webp": storedBlob })
  Object.defineProperty(view, "caches", { configurable: true, writable: true, value: mem2.caches })
  const gate2 = deferred<string>()
  const data2 = createDataStore({ principal: "person-d30-2", persistence: null })
  const nav2 = makeNav("k-d30-2" as KernelId, data2)
  const dispose2 = startTerminalOs(document, {
    identity: { principal: () => gate2.promise, lastPrincipal: () => "person-d30-2", userId: () => "person-d30-2" },
    storage: memoryStorage() as unknown as ClientStorage,
    navigator: nav2.navigator,
    data: data2,
    look: lookMocha,
    ...outOfReach,
  })
  t.after(async () => { gate2.resolve("person-d30-2"); await act(async () => dispose2()); await nav2.navigator.close() })

  await until(() => h2.decodes.some(d => d.src.startsWith("blob:")), "cached full decodes before reveal")
  await act(async () => { h2.resolveAllDecodes() })
  const root2 = document.querySelector<HTMLElement>(".terminal-os")!
  await until(() => h2.wallSource(root2.style.getPropertyValue("--landscape")) === "cached:catppuccin-mocha-phone", "cached full painted before reveal")
  await act(async () => { gate2.resolve("person-d30-2") })
  await until(() => document.documentElement.dataset.terminalBoot === "ready", "cached shell revealed")
  await flush(40)
  assert.equal(h2.fetchCalls.length, 0, "stored full picture issues zero network requests")
  assert.equal(h2.fetchedUrls.filter(u => u.includes("-preview.")).length, 0, "stored full picture never requests preview")
  await act(async () => dispose2())
  await nav2.navigator.close()

  // (3) Late preview arriving AFTER sharp picture must NEVER replace the sharp picture.
  setupAppContainer(t)
  const h3 = installLandscapeHarness(t, { compact: true })
  const mem3 = makeMemoryCache()
  Object.defineProperty(view, "caches", { configurable: true, writable: true, value: mem3.caches })
  const previewGate3 = deferred<void>()
  h3.fetchGates.set("catppuccin-mocha-phone-preview.", previewGate3)
  const data3 = createDataStore({ principal: "person-d30-3", persistence: null })
  const nav3 = makeNav("k-d30-3" as KernelId, data3)
  const dispose3 = startTerminalOs(document, {
    identity: { principal: async () => "person-d30-3", lastPrincipal: () => "person-d30-3", userId: () => "person-d30-3" },
    storage: memoryStorage() as unknown as ClientStorage,
    navigator: nav3.navigator,
    data: data3,
    look: lookMocha,
    ...outOfReach,
  })
  t.after(async () => { previewGate3.resolve(); await act(async () => dispose3()); await nav3.navigator.close() })

  await until(() => document.documentElement.dataset.terminalBoot === "ready", "revealed")
  await until(() => h3.decodes.some(d => h3.blobSources.get(d.src)?.includes("catppuccin-mocha-phone.")), "full finishes while preview is still held")
  await act(async () => { h3.resolveAllDecodes() })
  const root3 = document.querySelector<HTMLElement>(".terminal-os")!
  await until(() => h3.wallSource(root3.style.getPropertyValue("--landscape")).includes("catppuccin-mocha-phone."), "sharp full painted first")
  const sharpWall = root3.style.getPropertyValue("--landscape")

  // Now release the late preview and resolve any decode it attempts: sharp wall MUST remain untouched!
  await act(async () => { previewGate3.resolve() })
  await flush(40)
  await act(async () => { h3.resolveAllDecodes() })
  await flush(40)
  assert.equal(root3.style.getPropertyValue("--landscape"), sharpWall, "late preview must NEVER replace an already-shown sharp picture")
  await act(async () => dispose3())
  await nav3.navigator.close()

  // (4) Look change or width change drops BOTH old preview and old sharp picture.
  setupAppContainer(t)
  const h4 = installLandscapeHarness(t, { compact: false })
  const mem4 = makeMemoryCache()
  Object.defineProperty(view, "caches", { configurable: true, writable: true, value: mem4.caches })
  const oldPreviewGate = deferred<void>()
  const oldFullGate = deferred<void>()
  h4.fetchGates.set("catppuccin-mocha-desktop-preview.", oldPreviewGate)
  h4.fetchGates.set("catppuccin-mocha-desktop.", oldFullGate)
  let activeLook = builtInLook("catppuccin-mocha")
  const lookListeners = new Set<(next: PersonLook) => void>()
  const swLook: TerminalOsOptions["look"] = {
    current: () => activeLook,
    subscribe: fn => { lookListeners.add(fn); return () => { lookListeners.delete(fn) } },
    changeLayout: () => {},
    reset: () => {},
    document: () => new Promise(() => {}),
    known: true,
    settled: () => Promise.resolve(),
  }
  const data4 = createDataStore({ principal: "person-d30-4", persistence: null })
  const nav4 = makeNav("k-d30-4" as KernelId, data4)
  const dispose4 = startTerminalOs(document, {
    identity: { principal: async () => "person-d30-4", lastPrincipal: () => "person-d30-4", userId: () => "person-d30-4" },
    storage: memoryStorage() as unknown as ClientStorage,
    navigator: nav4.navigator,
    data: data4,
    look: swLook,
    ...outOfReach,
  })
  t.after(async () => { oldPreviewGate.resolve(); oldFullGate.resolve(); await act(async () => dispose4()); await nav4.navigator.close() })

  await until(() => document.documentElement.dataset.terminalBoot === "ready", "revealed")
  await until(() => h4.fetchCalls.some(c => c.url.includes("catppuccin-mocha-desktop-preview.")), "old preview in flight")
  await until(() => h4.fetchCalls.some(c => c.url.includes("catppuccin-mocha-desktop.")), "old full in flight")

  // Switch look AND width while both old requests are still in flight.
  await act(async () => {
    activeLook = builtInLook("dracula")
    for (const fn of lookListeners) fn(activeLook)
    h4.setCompact(true)
  })
  await act(async () => { oldPreviewGate.resolve(); oldFullGate.resolve() })
  await flush(30)
  await act(async () => { h4.resolveAllDecodes() })
  const root4 = document.querySelector<HTMLElement>(".terminal-os")!
  await until(() => h4.wallSource(root4.style.getPropertyValue("--landscape")).includes("dracula-phone."), "new dracula-phone sharp picture painted")
  assert.doesNotMatch(h4.wallSource(root4.style.getPropertyValue("--landscape")), /catppuccin-mocha/, "old look preview and full are both dropped")
})

test("Row 3061 (D31): visible wallpapers the person waits for never use low priority, while speculative preloadLandscape keeps low priority", async t => {
  // 1. Visible non-preview theme (original) prepared post-reveal must NOT set fetchPriority="low".
  setupAppContainer(t)
  const hOrig = installLandscapeHarness(t, { compact: false })
  const dataOrig = createDataStore({ principal: "person-d31-orig", persistence: null })
  const navOrig = makeNav("k-d31-orig" as KernelId, dataOrig)
  const lookOrig: TerminalOsOptions["look"] = {
    current: () => builtInLook("original"),
    subscribe: () => () => {},
    changeLayout: () => {},
    reset: () => {},
    document: () => new Promise(() => {}),
    known: true,
    settled: () => Promise.resolve(),
  }
  const disposeOrig = startTerminalOs(document, {
    identity: { principal: async () => "person-d31-orig", lastPrincipal: () => "person-d31-orig", userId: () => "person-d31-orig" },
    storage: memoryStorage() as unknown as ClientStorage,
    navigator: navOrig.navigator,
    data: dataOrig,
    look: lookOrig,
    ...outOfReach,
  })
  t.after(async () => { await act(async () => disposeOrig()); await navOrig.navigator.close() })

  await until(() => document.documentElement.dataset.terminalBoot === "ready", "original revealed")
  await until(() => hOrig.decodes.some(d => /original-desktop\./.test(d.src)), "original-desktop decode started")
  const origDecode = hOrig.decodes.find(d => /original-desktop\./.test(d.src))!
  assert.notEqual(origDecode.fetchPriority, "low", "visible non-preview wallpaper must not use low fetchPriority")
  await act(async () => { hOrig.resolveAllDecodes() })
  await act(async () => disposeOrig())
  await navOrig.navigator.close()

  // 2. Speculative background preloadLandscape (when nobody is waiting to see it) keeps low priority for both preview-backed and non-preview crops.
  setupAppContainer(t)
  const hPre = installLandscapeHarness(t, { compact: false })
  const view = document.defaultView!
  preloadLandscape(view, "catppuccin-mocha", false)
  await until(() => hPre.fetchCalls.some(c => /catppuccin-mocha-desktop\./.test(c.url)), "speculative mocha preload fetched")
  assert.equal(
    hPre.fetchCalls.find(c => /catppuccin-mocha-desktop\./.test(c.url))?.priority,
    "low",
    "speculative background preloadLandscape keeps low fetch priority",
  )
  preloadLandscape(view, "original", false)
  await until(() => hPre.decodes.some(d => /original-desktop\./.test(d.src)), "speculative original preload decoded")
  assert.equal(
    hPre.decodes.find(d => /original-desktop\./.test(d.src))?.fetchPriority,
    "low",
    "speculative background non-preview preloadLandscape keeps low fetchPriority",
  )
  await act(async () => { hPre.resolveAllDecodes() })
})

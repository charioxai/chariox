// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3052 (tracker#1998): on a narrow/phone viewport (<= 700px), the first revealed frame must already
// wear the phone layout (phone-shell & phone-prompt stylesheets + PhoneBar), never flashing the wide desktop layout first.
import assert from "node:assert/strict"
import test from "node:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import { builtInLook, lookStorageKey, lookStorageName, openOrRevealRoomWindow } from "@chariox/terminal-os-model"
import { ensureHeadStyle } from "./head-style.js"
import { phonePromptStyles } from "./phone-prompt-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { arrangement, memoryStorage, mount } from "./shell-test-support.js"

const storedLookStorage = () => {
  const storage = memoryStorage()
  storage.local.setItem(lookStorageName, lookStorageKey.serialize(builtInLook("original")))
  return storage
}

test("Row 3052: cold 390px phone start reveals ONLY after phone-shell, phone-prompt, and PhoneBar are mounted (never flashes wide layout)", async t => {
  let snapshotAtReveal: {
    readonly phoneShellSheet: boolean
    readonly phonePromptSheet: boolean
    readonly hasPhoneBar: boolean
    readonly placeholderRemoved: boolean
  } | null = null
  const disconnects: (() => void)[] = []

  await mount(t, {
    compact: true,
    storage: storedLookStorage(),
    beforeStart({ doc }) {
      doc.documentElement.dataset.terminalBoot = "pending"
      const placeholder = doc.createElement("div")
      placeholder.setAttribute("data-terminal-boot-placeholder", "")
      placeholder.textContent = "Connecting…"
      doc.body.prepend(placeholder)
      const observer = new doc.defaultView!.MutationObserver(() => {
        if (snapshotAtReveal === null && doc.documentElement.dataset.terminalBoot === "ready") {
          snapshotAtReveal = {
            phoneShellSheet: doc.head.querySelector('style[data-chariox-sheet="phone-shell"]') !== null,
            phonePromptSheet: doc.head.querySelector('style[data-chariox-sheet="phone-prompt"]') !== null,
            hasPhoneBar: doc.querySelector(".phone-bar, .phone-controls, .phone-bar-host") !== null,
            placeholderRemoved: doc.querySelector("[data-terminal-boot-placeholder]") === null,
          }
        }
      })
      observer.observe(doc.documentElement, { attributes: true, attributeFilter: ["data-terminal-boot"] })
      disconnects.push(() => observer.disconnect())
    },
  })
  for (const disconnect of disconnects) disconnect()

  assert.notEqual(snapshotAtReveal, null, "shell must reveal")
  assert.equal(snapshotAtReveal!.placeholderRemoved, true, "boot placeholder removed on reveal")
  assert.equal(snapshotAtReveal!.phoneShellSheet, true, "phone-shell stylesheet must be installed BEFORE reveal so wide layout never paints")
  assert.equal(snapshotAtReveal!.phonePromptSheet, true, "phone-prompt stylesheet must be installed BEFORE reveal so prompt bar never jumps")
  assert.equal(snapshotAtReveal!.hasPhoneBar, true, "PhoneBar must be mounted BEFORE reveal so top bar never pops in late")
})

test("Row 3052: phone reload with an open Room reveals only once RoomWindow is also mounted (no empty-frame flash)", async t => {
  let snapshotAtReveal: {
    readonly hasPhoneWindow: boolean
    readonly hasPhoneBar: boolean
    readonly hasRoomBody: boolean
  } | null = null
  const disconnects: (() => void)[] = []
  const shellWithRoom = openOrRevealRoomWindow(arrangement([]), {
    id: "",
    title: "Room 1",
    kind: "room",
    kernel: "k-1",
    roomId: "r-1",
  })

  await mount(t, {
    compact: true,
    storage: storedLookStorage(),
    shell: shellWithRoom,
    beforeStart({ doc }) {
      doc.documentElement.dataset.terminalBoot = "pending"
      const placeholder = doc.createElement("div")
      placeholder.setAttribute("data-terminal-boot-placeholder", "")
      placeholder.textContent = "Connecting…"
      doc.body.prepend(placeholder)
      const observer = new doc.defaultView!.MutationObserver(() => {
        if (snapshotAtReveal === null && doc.documentElement.dataset.terminalBoot === "ready") {
          snapshotAtReveal = {
            hasPhoneWindow: doc.querySelector('.shell[data-phone-window="true"]') !== null,
            hasPhoneBar: doc.querySelector(".phone-bar, .phone-controls, .phone-bar-host") !== null,
            hasRoomBody: doc.querySelector("[data-room-window], [data-agent-pane], .room-window, .room-views-layout") !== null,
          }
        }
      })
      observer.observe(doc.documentElement, { attributes: true, attributeFilter: ["data-terminal-boot"] })
      disconnects.push(() => observer.disconnect())
    },
  })
  for (const disconnect of disconnects) disconnect()

  assert.notEqual(snapshotAtReveal, null, "shell with open Room must reveal")
  assert.equal(snapshotAtReveal!.hasPhoneWindow, true, "reloaded phone shell must already mark data-phone-window=true on first reveal")
  assert.equal(snapshotAtReveal!.hasPhoneBar, true, "phone controls must already be mounted on first reveal")
  assert.equal(snapshotAtReveal!.hasRoomBody, true, "RoomWindow must already be mounted on first reveal instead of flashing an empty frame")
})

test("Row 3052: standalone apps/ui HTML carries inline --skin-page background before external stylesheet", () => {
  const buildScript = readFileSync(join(import.meta.dirname, "../../../../apps/ui/build.mjs"), "utf8")
  assert.match(buildScript, /<style>html\{background:var\(--skin-page/, "apps/ui/build.mjs must inline initial --skin-page background before external CSS link")
})

test("Row 3052: desktop 768px reveals immediately without waiting on phone chunks, and turning/narrowing to 390px switches with PhoneBar & stylesheets ready", async t => {
  let revealedOnDesktop = false
  const listeners = new Set<(event: MediaQueryListEvent) => void>()
  let isCompact = false
  const shell = await mount(t, {
    compact: false,
    storage: storedLookStorage(),
    beforeStart({ doc }) {
      doc.documentElement.dataset.terminalBoot = "pending"
      const view = doc.defaultView!
      view.matchMedia = ((query: string) => ({
        get matches() { return query === "(max-width: 700px)" ? isCompact : false },
        media: query,
        onchange: null,
        addEventListener(_type: string, fn: (event: MediaQueryListEvent) => void) {
          if (query === "(max-width: 700px)") listeners.add(fn)
        },
        removeEventListener(_type: string, fn: (event: MediaQueryListEvent) => void) {
          if (query === "(max-width: 700px)") listeners.delete(fn)
        },
        addListener() {},
        removeListener() {},
        dispatchEvent() { return true },
      })) as unknown as typeof view.matchMedia
    },
  })
  revealedOnDesktop = shell.doc.documentElement.dataset.terminalBoot === "ready"
  assert.equal(revealedOnDesktop, true, "desktop 768px reveals immediately")
  // Allow idle phone-chunk prefetch to settle.
  await new Promise(resolve => setTimeout(resolve, 350))
  // Simulate rotating phone or narrowing computer window from 768px -> 390px.
  const { act } = await import("react")
  await act(async () => {
    isCompact = true
    for (const fn of [...listeners]) fn({ matches: true, media: "(max-width: 700px)" } as MediaQueryListEvent)
  })
  assert.notEqual(shell.doc.querySelector(".phone-bar, .phone-controls, .phone-bar-host"), null, "PhoneBar renders immediately on resize/orientation change")
  assert.notEqual(shell.doc.head.querySelector('style[data-chariox-sheet="phone-shell"]'), null, "phone-shell stylesheet is installed on resize/orientation change")
  assert.notEqual(shell.doc.head.querySelector('style[data-chariox-sheet="phone-prompt"]'), null, "phone-prompt stylesheet is installed on resize/orientation change")
})

test("Row 3052 (A): fresh load, reload in a Room, landscape turn, and narrowed window all end with identical stylesheet cascade order (base shell < phone-shell < phone-prompt)", async t => {
  const cascadeSignature = (doc: Document) => {
    const styles = [...doc.head.querySelectorAll("style")]
    const lastBaseIdx = styles.reduce((acc, el, idx) => (!el.dataset.charioxSheet && (el.textContent?.includes(".desktop-icon-grid") || el.textContent?.includes(".shell.self-hosted")) ? idx : acc), -1)
    const phoneShellIdx = styles.findIndex(el => el.dataset.charioxSheet === "phone-shell")
    const phonePromptIdx = styles.findIndex(el => el.dataset.charioxSheet === "phone-prompt")
    assert.ok(lastBaseIdx >= 0, "base shell sheets must be mounted")
    assert.ok(phoneShellIdx >= 0, "phone-shell sheet must be mounted")
    assert.ok(phonePromptIdx >= 0, "phone-prompt sheet must be mounted")
    return {
      phoneShellAfterBase: phoneShellIdx > lastBaseIdx,
      phonePromptAfterPhoneShell: phonePromptIdx > phoneShellIdx,
    }
  }

  const expected = { phoneShellAfterBase: true, phonePromptAfterPhoneShell: true }
  let freshSig: { readonly phoneShellAfterBase: boolean; readonly phonePromptAfterPhoneShell: boolean } | undefined
  let reloadRoomSig: { readonly phoneShellAfterBase: boolean; readonly phonePromptAfterPhoneShell: boolean } | undefined
  let turnedSig: { readonly phoneShellAfterBase: boolean; readonly phonePromptAfterPhoneShell: boolean } | undefined
  let narrowedSig: { readonly phoneShellAfterBase: boolean; readonly phonePromptAfterPhoneShell: boolean } | undefined

  // 1) Fresh compact load where start.ts preloaded phone-prompt + phone-shell BEFORE mountShellSheets (even in reverse order).
  await t.test("fresh compact load (reversed pre-warm order)", async sub => {
    const fresh = await mount(sub, {
      compact: true,
      beforeStart({ doc }) {
        ensureHeadStyle(doc, "phone-prompt", phonePromptStyles)
        ensureHeadStyle(doc, "phone-shell", phoneShellStyles)
      },
    })
    freshSig = cascadeSignature(fresh.doc)
    assert.deepEqual(freshSig, expected, "fresh compact load must place phone-shell & phone-prompt after base shell sheets")
  })

  // 2) Reload in an open Room where start.ts preloaded phone-shell + phone-prompt BEFORE mountShellSheets.
  await t.test("reload in an open Room", async sub => {
    const shellWithRoom = openOrRevealRoomWindow(arrangement([]), {
      id: "", title: "Room 1", kind: "room", kernel: "k-1", roomId: "r-1",
    })
    const reloadRoom = await mount(sub, {
      compact: true,
      shell: shellWithRoom,
      beforeStart({ doc }) {
        ensureHeadStyle(doc, "phone-shell", phoneShellStyles)
        ensureHeadStyle(doc, "phone-prompt", phonePromptStyles)
      },
    })
    reloadRoomSig = cascadeSignature(reloadRoom.doc)
    assert.deepEqual(reloadRoomSig, expected, "reload in Room must place phone-shell & phone-prompt after base shell sheets")
  })

  // 3) Turned from landscape (844x390 -> 390x844) & (4) Narrowed computer window (768 -> 390).
  const runResizeSubtest = async (sub: typeof t) => {
    const listeners = new Set<(event: MediaQueryListEvent) => void>()
    let isCompact = false
    const env = await mount(sub, {
      compact: false,
      beforeStart({ doc }) {
        const view = doc.defaultView!
        view.matchMedia = ((query: string) => ({
          get matches() { return query === "(max-width: 700px)" ? isCompact : false },
          media: query, onchange: null,
          addEventListener(_type: string, fn: (event: MediaQueryListEvent) => void) { if (query === "(max-width: 700px)") listeners.add(fn) },
          removeEventListener(_type: string, fn: (event: MediaQueryListEvent) => void) { if (query === "(max-width: 700px)") listeners.delete(fn) },
          addListener() {}, removeListener() {}, dispatchEvent() { return true },
        })) as unknown as typeof view.matchMedia
      },
    })
    const { act } = await import("react")
    await act(async () => {
      isCompact = true
      for (const fn of [...listeners]) fn({ matches: true, media: "(max-width: 700px)" } as MediaQueryListEvent)
    })
    await new Promise(resolve => setTimeout(resolve, 50))
    return cascadeSignature(env.doc)
  }

  await t.test("turned from landscape", async sub => {
    turnedSig = await runResizeSubtest(sub)
    assert.deepEqual(turnedSig, expected, "landscape-to-portrait turn must place phone-shell & phone-prompt after base shell sheets")
  })

  await t.test("narrowed computer window", async sub => {
    narrowedSig = await runResizeSubtest(sub)
    assert.deepEqual(narrowedSig, expected, "narrowed desktop window must place phone-shell & phone-prompt after base shell sheets")
  })

  assert.deepEqual(freshSig, turnedSig, "fresh load and landscape turn must end in the exact same stylesheet cascade order")
  assert.deepEqual(reloadRoomSig, narrowedSig, "reload in Room and narrowed window must end in the exact same stylesheet cascade order")
})

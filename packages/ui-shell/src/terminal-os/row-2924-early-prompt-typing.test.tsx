// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { promptDraftId, readPromptDraft, savePromptDraft } from "@chariox/terminal-domain"
import { activeTabForFrame, initialShellState, openWindow, phoneMediaQuery, saveShellState, selectWindowPromptTarget, shellStateStorageName, type ShellState } from "@chariox/terminal-os-model"
import { startEarlyPromptTyping } from "../platform/early-prompt-typing.js"
import { startOsViewFirstPaint } from "../platform/os-view-cache-page.js"
import { terminalViewCacheInvalidatedEvent, terminalViewStorageEpoch } from "../terminal/terminal-view-cache-store.js"
import { desktopPromptVisibilityKey, resetFloatingPromptRuntimeForTests } from "./floating-prompt-pref.js"
import { focusKey } from "./prompt-focus.js"
import { id, memoryStorage, mount } from "./shell-test-support.js"

const connected = { state: "ready", protocol: 1144 } as const
const roomOneOpen = openWindow(initialShellState(), { id: "", kind: "room", title: "Demo App", kernel: "k1", roomId: "room-1" })
const roomOneAgentTwo = (() => {
  const base = openWindow(initialShellState(), { id: "", kind: "room", title: "Demo App", kernel: "k1", roomId: "room-1" })
  const win = base.desks[0]!.windows[0]!
  return selectWindowPromptTarget(base, win.id, activeTabForFrame(win).id, "promptAgentId", "agent-2")
})()

const lockedScreenState = {
  pin_configured: true,
  locked: true,
  chariox_locked: true,
  shell_locked: false,
  screen_blanked: false,
  auto_lock_secs: 300,
  failed_attempts: 0,
  enforced_for_client: true,
  do_not_disturb: false,
} as const

/** Models a real browser's keydown -> default text insertion / Backspace / caret update on the active field. */
function browserKey(doc: Document, key: string, init: KeyboardEventInit = {}) {
  const view = doc.defaultView!
  const target = (doc.activeElement as HTMLElement | null) ?? doc.body
  const event = new view.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init })
  target.dispatchEvent(event)
  if (event.defaultPrevented) return event
  const active = doc.activeElement
  if (!(active instanceof view.HTMLTextAreaElement || active instanceof view.HTMLInputElement)) return event
  if (active.disabled || active.readOnly) return event
  const start = active.selectionStart ?? active.value.length
  const end = active.selectionEnd ?? start
  if (!init.ctrlKey && !init.metaKey && !init.altKey && key.length === 1) {
    active.value = active.value.slice(0, start) + key + active.value.slice(end)
    active.setSelectionRange(start + 1, start + 1)
    active.dispatchEvent(new view.Event("input", { bubbles: true }))
  } else if (key === "Backspace" && !init.ctrlKey && !init.metaKey && !init.altKey) {
    const from = start === end ? Math.max(0, start - 1) : start
    active.value = active.value.slice(0, from) + active.value.slice(end)
    active.setSelectionRange(from, from)
    active.dispatchEvent(new view.Event("input", { bubbles: true }))
  } else if (key === "ArrowLeft" && !init.shiftKey) {
    const pos = Math.max(0, start - 1)
    active.setSelectionRange(pos, pos)
  } else if (key === "ArrowRight" && !init.shiftKey) {
    const pos = Math.min(active.value.length, end + 1)
    active.setSelectionRange(pos, pos)
  }
  return event
}

function browserType(doc: Document, text: string) {
  for (const ch of text) browserKey(doc, ch)
}

async function until(check: () => boolean, label: string, timeoutMs = 2500) {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    if (check()) return
    await new Promise(resolve => setTimeout(resolve, 10))
  }
  assert.ok(check(), `never happened: ${label}`)
}

async function startDeferredShell(t: test.TestContext, options: {
  readonly lastPrincipal: string | null
  readonly shell?: ShellState
  readonly resolvedShell?: ShellState
  readonly hidden?: boolean
  readonly storage?: ReturnType<typeof memoryStorage>
  readonly screenLock?: unknown
  readonly compact?: boolean
  readonly url?: string
  readonly moreAgents?: readonly string[]
  readonly late?: boolean
  readonly beforeStart?: (ctx: { readonly doc: Document }) => void
}) {
  const storage = options.storage ?? memoryStorage()
  const principalKey = options.lastPrincipal ?? "person-1"
  if (options.shell) saveShellState(storage, principalKey, options.shell)
  if (options.hidden) storage.write(desktopPromptVisibilityKey(principalKey), "hidden")
  let resolvePrincipal!: (principal: string) => void
  const principalPromise = new Promise<string>(resolve => { resolvePrincipal = resolve })

  const shell = await mount(t, {
    principal: principalKey,
    storage,
    compact: options.compact,
    url: options.url ?? "https://app.chariox.test/terminal",
    localKernelId: id("k1"),
    screenLock: options.screenLock,
    identity: {
      principal: () => principalPromise,
      lastPrincipal: () => options.lastPrincipal,
      userId: () => options.lastPrincipal,
    },
    beforeStart: ({ doc, kernel }) => {
      kernel.startedPromptId = "prompt-2"
      if (options.moreAgents) kernel.moreAgents = options.moreAgents
      options.beforeStart?.({ doc })
    },
  })
  if (!options.late) await act(async () => { shell.kernel.setStatus(connected) })
  return {
    ...shell,
    resolvePrincipal: async (principal: string) => {
      if (options.resolvedShell) saveShellState(storage, principal, options.resolvedShell)
      await act(async () => {
        resolvePrincipal(principal)
        await new Promise(resolve => setTimeout(resolve, 25))
      })
    },
  }
}

test("row 2924 / 3153 (R1): typing while shell is revealed in loading preview with bar hidden and window open keeps every letter, caret and focus in one handoff", async t => {
  resetFloatingPromptRuntimeForTests()
  const shell = await startDeferredShell(t, {
    lastPrincipal: "person-1",
    shell: roomOneOpen,
    hidden: true,
  })
  const { doc } = shell
  const view = doc.defaultView!

  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "shell preview revealed")
  assert.equal(doc.querySelector("[data-prompt-input]"), null, "PromptBar not mounted while session is loading")

  browserType(doc, "hello")
  const sink = doc.querySelector<HTMLTextAreaElement>("[data-early-prompt-sink]")
  assert.ok(sink, "off-screen early typing field exists")
  assert.equal(doc.activeElement, sink, "first printable key focused off-screen field")
  assert.equal(sink.value, "hello")
  for (let i = 0; i < view.localStorage.length; i++) {
    const k = view.localStorage.key(i)!
    assert.ok(!(view.localStorage.getItem(k) ?? "").includes("hello"), "early text never written to localStorage")
  }
  for (let i = 0; i < view.sessionStorage.length; i++) {
    const k = view.sessionStorage.key(i)!
    assert.ok(!(view.sessionStorage.getItem(k) ?? "").includes("hello"), "early text never written to sessionStorage")
  }

  await shell.resolvePrincipal("person-1")
  await until(() => doc.querySelector("[data-prompt-input]") !== null, "PromptBar mounted")
  const bar = doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const input = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(doc.querySelector("[data-early-prompt-sink]"), null, "off-screen field removed after handoff")
  assert.equal(input.value, "hello", "all early letters preserved in order")
  assert.equal(input.selectionStart, 5)
  assert.equal(input.selectionEnd, 5)
  assert.equal(doc.activeElement, input, "focus transferred to PromptBar textarea")
  assert.ok(bar.dataset.desktopFloating === "true" || bar.dataset.desktopHidden === undefined, "box is visible for typing")

  await act(async () => { browserType(doc, "!") })
  assert.equal(input.value, "hello!")
})

for (const hidden of [false, true] as const) {
  test(`row 2924 (R2, hidden=${hidden}): typing during cached first paint (before startTerminalOs) survives both Gap A and Gap B`, async t => {
    let releaseChunk: (() => void) | null = null
    if (hidden) {
      resetFloatingPromptRuntimeForTests(() => new Promise(resolve => {
        releaseChunk = () => { void import("./floating-prompt-runtime.js").then(resolve) }
      }))
    } else {
      resetFloatingPromptRuntimeForTests()
    }
    const storage = memoryStorage()
    saveShellState(storage, "person-1", roomOneOpen)
    const rawShell = storage.values.get(`${shellStateStorageName}:person-1`) ?? null

    const shell = await startDeferredShell(t, {
      lastPrincipal: "person-1",
      shell: roomOneOpen,
      hidden,
      storage,
      beforeStart: ({ doc }) => {
        const view = doc.defaultView!
        view.localStorage.setItem("chariox.browser-cache-principal-v1", "person-1")
        if (rawShell) view.localStorage.setItem(`${shellStateStorageName}:person-1`, rawShell)
        view.sessionStorage.setItem("chariox.os.painted-view.v1", JSON.stringify({
          principal: "person-1",
          epoch: terminalViewStorageEpoch(),
          path: "/terminal",
          shell: rawShell,
          width: view.innerWidth,
          height: view.innerHeight,
          recipient: "agent:k1/room-1/agent-1",
          panes: [{ window: null, kind: "dock", html: "<div>dock</div>", rect: { x: 0, y: 0, width: 64, height: 900 } }],
        }))
        const sym = Symbol.for("chariox.page.os-view-first-paint")
        const st = (globalThis as Record<symbol, { overlays?: Map<unknown, HTMLElement>; started?: boolean }>)[sym]
        if (st) { st.overlays?.clear(); st.started = false }
        startOsViewFirstPaint()
        // Gap A: type BEFORE startTerminalOs is called!
        browserType(doc, "abc")
      },
    })
    const { doc } = shell
    await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")
    // Gap B: type MORE while session.status === "loading"
    browserType(doc, "de")

    await shell.resolvePrincipal("person-1")
    await until(() => doc.querySelector("[data-prompt-input]") !== null, "PromptBar mounted")
    const input = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    assert.equal(input.value, "abcde", `all Gap A + Gap B letters preserved (hidden=${hidden})`)
    assert.equal(input.selectionStart, 5)
    assert.equal(doc.activeElement, input)
    assert.equal(doc.querySelector("[data-early-prompt-sink]"), null)
    if (releaseChunk) {
      await act(async () => { releaseChunk!(); await new Promise(r => setTimeout(r, 20)) })
      assert.equal(input.value, "abcde", "text survives floating chunk arrival")
    }
  })
}

test("row 2924 (R3): accents/dead-key IME composition across mount, Backspace, and caret position are preserved", async t => {
  resetFloatingPromptRuntimeForTests()
  const shell = await startDeferredShell(t, {
    lastPrincipal: "person-1",
    shell: roomOneOpen,
    hidden: true,
  })
  const { doc } = shell
  const view = doc.defaultView!
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")

  browserType(doc, "abx")
  browserKey(doc, "Backspace")
  browserKey(doc, "ArrowLeft")
  browserType(doc, "ñ")
  const sink = doc.querySelector<HTMLTextAreaElement>("[data-early-prompt-sink]")!
  assert.ok(sink, "off-screen sink exists")
  assert.equal(sink.value, "añb")
  assert.equal(sink.selectionStart, 2)

  sink.dispatchEvent(new view.KeyboardEvent("keydown", { key: "Dead", bubbles: true, cancelable: true }))
  sink.dispatchEvent(new view.Event("compositionstart", { bubbles: true }))

  await shell.resolvePrincipal("person-1")
  await until(() => doc.querySelector("[data-prompt-input]") !== null, "PromptBar mounted")
  assert.ok(doc.querySelector("[data-early-prompt-sink]"), "waits for compositionend before removing sink")

  await act(async () => {
    sink.value = sink.value.slice(0, 2) + "ä" + sink.value.slice(2)
    sink.setSelectionRange(3, 3)
    sink.dispatchEvent(new view.Event("compositionend", { bubbles: true }))
    await new Promise(resolve => setTimeout(resolve, 20))
  })

  const input = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(doc.querySelector("[data-early-prompt-sink]"), null, "sink removed after compositionend handoff")
  assert.equal(input.value, "añäb")
  assert.equal(input.selectionStart, 3)
  assert.equal(input.selectionEnd, 3)
  assert.equal(doc.activeElement, input)
})

test("row 2924 (R4): stored draft from before is kept and early letters go behind it", async t => {
  resetFloatingPromptRuntimeForTests()
  const storage = memoryStorage()
  const agentKey = promptDraftId({ kind: "agent", source: "window", agent: { kernelId: id("k1"), sessionId: "room-1", agentId: "agent-1" } })
  savePromptDraft(storage, "person-1", agentKey, { text: "earlier ", attachments: [] })

  const shell = await startDeferredShell(t, {
    lastPrincipal: "person-1",
    shell: roomOneOpen,
    hidden: false,
    storage,
  })
  const { doc } = shell
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")
  browserType(doc, "later")

  await shell.resolvePrincipal("person-1")
  await until(() => doc.querySelector("[data-prompt-input]") !== null, "PromptBar mounted")
  await until(() => doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")?.value === "earlier later", "stored draft combined behind early letters")
  const input = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(input.value, "earlier later")
  assert.equal(input.selectionStart, "earlier later".length)
})

test("row 2924 (R5a): early Enter sends once with stored draft when chosen agent matches first picture", async t => {
  resetFloatingPromptRuntimeForTests()
  const storage = memoryStorage()
  const agentRef = { kernelId: id("k1"), sessionId: "room-1", agentId: "agent-1" }
  storage.write(focusKey("person-1"), { kind: "room", agent: agentRef })
  savePromptDraft(storage, "person-1", promptDraftId({ kind: "agent", source: "window", agent: agentRef }), { text: "hi ", attachments: [] })

  const shell = await startDeferredShell(t, {
    lastPrincipal: "person-1",
    shell: roomOneOpen,
    hidden: true,
    storage,
  })
  const { doc } = shell
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")
  browserType(doc, "there")
  browserKey(doc, "Enter")

  await shell.resolvePrincipal("person-1")
  await until(() => shell.kernel.requests.some(r => "SubmitPrompt" in r), "early Enter submitted once to matching agent")
  const submits = shell.kernel.requests.filter(r => "SubmitPrompt" in r)
  assert.equal(submits.length, 1, "sent exactly once")
  const sent = (submits[0] as { SubmitPrompt: { session_id: string; target_agent_id: string; prompt: string } }).SubmitPrompt
  assert.equal(sent.session_id, "room-1")
  assert.equal(sent.target_agent_id, "agent-1")
  assert.equal(sent.prompt, "hi there")
})

test("row 2924 (R5b): early Enter does NOT send and leaves text in box when chosen agent differs after loading", async t => {
  resetFloatingPromptRuntimeForTests()
  const storage = memoryStorage()
  saveShellState(storage, "person-1", roomOneAgentTwo)
  const rawShell = storage.values.get(`${shellStateStorageName}:person-1`) ?? null

  const shell = await startDeferredShell(t, {
    lastPrincipal: "person-1",
    shell: roomOneAgentTwo,
    hidden: true,
    storage,
    moreAgents: ["agent-2"],
    beforeStart: ({ doc }) => {
      const view = doc.defaultView!
      view.localStorage.setItem("chariox.browser-cache-principal-v1", "person-1")
      if (rawShell) view.localStorage.setItem(`${shellStateStorageName}:person-1`, rawShell)
      view.sessionStorage.setItem("chariox.os.painted-view.v1", JSON.stringify({
        principal: "person-1",
        epoch: terminalViewStorageEpoch(),
        path: "/terminal",
        shell: rawShell,
        width: view.innerWidth,
        height: view.innerHeight,
        recipient: "agent:k1/room-1/agent-1",
        panes: [{ window: null, kind: "dock", html: "<div>dock</div>", rect: { x: 0, y: 0, width: 64, height: 900 } }],
      }))
      const sym = Symbol.for("chariox.page.os-view-first-paint")
      const st = (globalThis as Record<symbol, { overlays?: Map<unknown, HTMLElement>; started?: boolean }>)[sym]
      if (st) { st.overlays?.clear(); st.started = false }
      startOsViewFirstPaint()
      // First picture showed agent-1; user types + presses Enter early before agent-2 loads.
      browserType(doc, "wrong target")
      browserKey(doc, "Enter")
    },
  })
  const { doc } = shell
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")

  await shell.resolvePrincipal("person-1")
  await until(() => doc.querySelector("[data-prompt-input]") !== null, "PromptBar mounted")
  await new Promise(resolve => setTimeout(resolve, 120))
  const submits = shell.kernel.requests.filter(r => "SubmitPrompt" in r)
  assert.equal(submits.length, 0, "must NOT auto-send when loaded recipient differs from first picture")
  const input = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(input.value, "wrong target", "text kept in box when recipient changed")
})

test("row 2924 (R6a): locked page never captures early keys", async t => {
  resetFloatingPromptRuntimeForTests()
  const shell = await startDeferredShell(t, {
    lastPrincipal: "person-1",
    shell: roomOneOpen,
    hidden: true,
    screenLock: lockedScreenState,
  })
  const { doc } = shell
  await until(() => doc.documentElement.dataset.terminalBoot === "ready" || doc.querySelector("[data-device-lock-screen]") !== null, "locked boot revealed")
  browserType(doc, "1234")
  assert.equal(doc.querySelector("[data-early-prompt-sink]"), null, "locked page never creates early sink")
})

test("row 2924 (R6b): visible password / Vault / dialog field blocks early capture", async t => {
  resetFloatingPromptRuntimeForTests()
  const shell = await startDeferredShell(t, { lastPrincipal: "person-1", shell: roomOneOpen, hidden: true })
  const { doc } = shell
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")
  const pw = doc.createElement("input")
  pw.type = "password"
  doc.body.append(pw)
  browserType(doc, "s3cr3t")
  assert.equal(doc.querySelector("[data-early-prompt-sink]"), null, "password field on page blocks early sink")
  pw.remove()
})

test("row 2924 (R6c): another person signed in drops buffered text with zero leak", async t => {
  resetFloatingPromptRuntimeForTests()
  const shell = await startDeferredShell(t, { lastPrincipal: "person-A", shell: roomOneOpen, hidden: false })
  const { doc } = shell
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")
  browserType(doc, "private to A")
  assert.equal(doc.querySelector<HTMLTextAreaElement>("[data-early-prompt-sink]")?.value, "private to A")
  await shell.resolvePrincipal("person-B")
  await until(() => doc.querySelector("[data-prompt-input]") !== null, "Person B PromptBar mounted")
  assert.equal(doc.querySelector("[data-early-prompt-sink]"), null)
  assert.equal(doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, "", "Person B must never receive Person A's early typing")
})

test("row 2924 (R6d): sign-out / cache invalidation event wipes and removes early sink", async t => {
  resetFloatingPromptRuntimeForTests()
  const shell = await startDeferredShell(t, { lastPrincipal: "person-1", shell: roomOneOpen, hidden: false })
  const { doc } = shell
  const view = doc.defaultView!
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")
  browserType(doc, "wipeme")
  assert.ok(doc.querySelector("[data-early-prompt-sink]"))
  view.dispatchEvent(new view.Event(terminalViewCacheInvalidatedEvent))
  assert.equal(doc.querySelector("[data-early-prompt-sink]"), null, "sign-out/invalidation removes sink immediately")
})

test("row 2924 (R6e): clicked input field keeps its keys and is never stolen on PromptBar mount", async t => {
  resetFloatingPromptRuntimeForTests()
  const shell = await startDeferredShell(t, { lastPrincipal: "person-1", shell: roomOneOpen, hidden: false })
  const { doc } = shell
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")
  const search = doc.createElement("input")
  search.type = "text"
  doc.body.append(search)
  search.focus()
  browserType(doc, "findme")
  assert.equal(search.value, "findme", "clicked input kept all its keys")
  assert.equal(doc.querySelector("[data-early-prompt-sink]"), null)
  await shell.resolvePrincipal("person-1")
  await until(() => doc.querySelector("[data-prompt-input]") !== null, "PromptBar mounted")
  assert.equal(doc.activeElement, search, "PromptBar mount must not steal focus from clicked field")
  assert.equal(doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, "")
})

test("row 2924 (R7a): Ctrl/Alt/Cmd combinations, Escape, Tab, arrows and empty Backspace stay untouched", async t => {
  resetFloatingPromptRuntimeForTests()
  const shell = await startDeferredShell(t, { lastPrincipal: "person-1", shell: roomOneOpen, hidden: true })
  const { doc } = shell
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")
  browserKey(doc, "k", { ctrlKey: true })
  browserKey(doc, "k", { metaKey: true })
  browserKey(doc, "f", { altKey: true })
  browserKey(doc, "Escape")
  browserKey(doc, "Tab")
  browserKey(doc, "ArrowDown")
  browserKey(doc, "Backspace")
  assert.equal(doc.querySelector("[data-early-prompt-sink]"), null, "shortcuts and nav keys never focus early sink")
})

test("row 2924 (R7b): phone viewport opens no keyboard by itself on load", async t => {
  resetFloatingPromptRuntimeForTests()
  const shell = await startDeferredShell(t, { lastPrincipal: "person-1", shell: roomOneOpen, hidden: false, compact: true, url: "https://app.chariox.test/terminal?top_inset=44" })
  const { doc } = shell
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "phone preview revealed")
  assert.equal(doc.activeElement, doc.body, "phone never focuses any field on load")
  assert.equal(doc.querySelector("[data-early-prompt-sink]"), null)
})

test("row 2924 (R8a): early Enter with follow-up text behind it leaves hidden bar open with caret focused in follow-up", async t => {
  resetFloatingPromptRuntimeForTests()
  const storage = memoryStorage()
  const agentRef = { kernelId: id("k1"), sessionId: "room-1", agentId: "agent-1" }
  storage.write(focusKey("person-1"), { kind: "room", agent: agentRef })

  const shell = await startDeferredShell(t, {
    lastPrincipal: "person-1",
    shell: roomOneOpen,
    hidden: true,
    storage,
  })
  const { doc } = shell
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")
  browserType(doc, "first msg")
  browserKey(doc, "Enter")
  browserType(doc, "follow up")
  const sink = doc.querySelector<HTMLTextAreaElement>("[data-early-prompt-sink]")!
  sink.setSelectionRange(6, 6)

  await shell.resolvePrincipal("person-1")
  await until(() => shell.kernel.requests.some(r => "SubmitPrompt" in r), "first message submitted")
  await until(() => doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")?.value === "follow up", "follow-up text in box")
  await until(() => doc.querySelector<HTMLElement>("[data-prompt-bar]")?.dataset.desktopFloating === "true", "hidden desktop bar stays open for follow-up")
  const input = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await until(() => doc.activeElement === input, "follow-up textarea receives focus")
  assert.equal(input.value, "follow up")
  assert.equal(input.selectionStart, 6)
  assert.equal(input.selectionEnd, 6)
  const submits = shell.kernel.requests.filter(r => "SubmitPrompt" in r)
  assert.equal(submits.length, 1)
  assert.equal((submits[0] as { SubmitPrompt: { prompt: string } }).SubmitPrompt.prompt, "first msg")
})

test("row 2924 (R8c): none-to-agent migration preserves early caret on a wide hidden desktop bar", async t => {
  resetFloatingPromptRuntimeForTests()
  const storage = memoryStorage()
  const agentRef = { kernelId: id("k1"), sessionId: "room-1", agentId: "agent-1" }
  savePromptDraft(storage, "person-1", promptDraftId({ kind: "agent", source: "window", agent: agentRef }), { text: "pre ", attachments: [] })

  const shell = await startDeferredShell(t, {
    lastPrincipal: "person-1",
    shell: roomOneOpen,
    hidden: true,
    storage,
  })
  const { doc } = shell
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")
  browserType(doc, "abcd")
  const sink = doc.querySelector<HTMLTextAreaElement>("[data-early-prompt-sink]")!
  // Put caret between "ab" and "cd" (index 2).
  sink.setSelectionRange(2, 2)

  await shell.resolvePrincipal("person-1")
  await until(() => doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")?.value === "pre abcd", "migrated behind stored draft")
  const input = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await until(() => doc.activeElement === input, "focused after reveal + migration")
  assert.equal(input.selectionStart, "pre ".length + 2, "early caret preserved across none->agent migration")
  assert.equal(input.selectionEnd, "pre ".length + 2)
})

test("row 2924 (R8d): early Enter follow-up text is restored and persisted before a delayed send finishes, keeping subsequent typing in order", async t => {
  resetFloatingPromptRuntimeForTests()
  const storage = memoryStorage()
  const agentRef = { kernelId: id("k1"), sessionId: "room-1", agentId: "agent-1" }
  const draftId = promptDraftId({ kind: "agent", source: "window", agent: agentRef })
  storage.write(focusKey("person-1"), { kind: "room", agent: agentRef })

  const shell = await startDeferredShell(t, {
    lastPrincipal: "person-1",
    shell: roomOneOpen,
    hidden: true,
    storage,
  })
  const { doc } = shell

  // Delay SubmitPrompt until the test explicitly resolves it.
  let releaseSubmit!: () => void
  const submitHeld = new Promise<void>(resolve => { releaseSubmit = resolve })
  const origSend = shell.kernel.send.bind(shell.kernel)
  let dispatched = false
  shell.kernel.send = (async (request) => {
    if ("SubmitPrompt" in request) {
      dispatched = true
      await submitHeld
    }
    return origSend(request)
  }) as typeof shell.kernel.send

  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")
  browserType(doc, "hello")
  browserKey(doc, "Enter")
  browserType(doc, "world")

  await shell.resolvePrincipal("person-1")
  await until(() => dispatched, "first message dispatched to kernel")
  // While SubmitPrompt is STILL in flight: "world" must already be in the box, focused at the end, and persisted in storage.
  await until(() => doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")?.value === "world", "follow-up restored before delayed send completes")
  const input = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await until(() => doc.activeElement === input, "follow-up focused before delayed send completes")
  assert.equal(input.selectionStart, "world".length)
  assert.equal(readPromptDraft(storage, "person-1", draftId).text, "world", "follow-up persisted to storage before delayed send completes")

  // Typing "!" while the first send is still waiting produces "world!" (never "!world").
  await act(async () => {
    const nativeValueSetter = Object.getOwnPropertyDescriptor(doc.defaultView!.HTMLTextAreaElement.prototype, "value")!.set!
    nativeValueSetter.call(input, "world!")
    input.setSelectionRange(6, 6)
    input.dispatchEvent(new doc.defaultView!.Event("input", { bubbles: true }))
  })
  assert.equal(input.value, "world!")

  // Resolving the delayed send keeps "world!" untouched (no duplicate or reordered follow-up).
  await act(async () => {
    releaseSubmit()
    await Promise.resolve()
    await Promise.resolve()
  })
  assert.equal(doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")?.value, "world!")
  const submits = shell.kernel.requests.filter(r => "SubmitPrompt" in r)
  assert.equal(submits.length, 1)
  assert.equal((submits[0] as { SubmitPrompt: { prompt: string } }).SubmitPrompt.prompt, "hello")
})

test("row 2924 (R8e): early Enter pressed before startTerminalOs (when start.ts armed without expectedRecipient) still sends once to the remembered Room agent and keeps follow-up in box", async t => {
  resetFloatingPromptRuntimeForTests()
  const storage = memoryStorage()
  const agentRef = { kernelId: id("k1"), sessionId: "room-1", agentId: "agent-1" }
  const draftId = promptDraftId({ kind: "agent", source: "window", agent: agentRef })
  storage.write(focusKey("person-1"), { kind: "room", agent: agentRef })

  const shell = await startDeferredShell(t, {
    lastPrincipal: "person-1",
    shell: roomOneOpen,
    hidden: false,
    storage,
    beforeStart: ({ doc }) => {
      // Exact sequence from apps/ui/src/start.ts:59 on a slow empty-cache reload:
      // early typing is armed with expectedPrincipal only (no expectedRecipient yet),
      // and the user types + presses Enter + types follow-up before startTerminalOs runs.
      startEarlyPromptTyping(doc, { expectedPrincipal: "person-1" })
      browserType(doc, "early-send-msg-fix")
      browserKey(doc, "Enter")
      browserType(doc, "followup-draft-fix")
    },
  })
  const { doc } = shell
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")
  await shell.resolvePrincipal("person-1")
  await until(() => shell.kernel.requests.some(r => "SubmitPrompt" in r), "early Enter submitted once to remembered Room agent")
  await until(() => doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")?.value === "followup-draft-fix", "follow-up text alone in box")
  const submits = shell.kernel.requests.filter(r => "SubmitPrompt" in r)
  assert.equal(submits.length, 1, "sent exactly once")
  const sent = (submits[0] as { SubmitPrompt: { session_id: string; target_agent_id: string; prompt: string } }).SubmitPrompt
  assert.equal(sent.session_id, "room-1")
  assert.equal(sent.target_agent_id, "agent-1")
  assert.equal(sent.prompt, "early-send-msg-fix")
  const input = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(input.value, "followup-draft-fix")
  assert.equal(readPromptDraft(storage, "person-1", draftId).text, "followup-draft-fix")
  await until(() => doc.activeElement === input, "follow-up textarea focused")
})

test("row 2924 (R8f): early Enter pressed before startTerminalOs with an open Room window (no savedFocus / activeAgentId) sends once to that Room's default agent", async t => {
  resetFloatingPromptRuntimeForTests()
  const storage = memoryStorage()

  const shell = await startDeferredShell(t, {
    lastPrincipal: "person-1",
    shell: roomOneOpen,
    hidden: false,
    storage,
    beforeStart: ({ doc }) => {
      startEarlyPromptTyping(doc, { expectedPrincipal: "person-1" })
      browserType(doc, "default-agent-msg")
      browserKey(doc, "Enter")
      browserType(doc, "after-default")
    },
  })
  const { doc } = shell
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")
  await shell.resolvePrincipal("person-1")
  await until(() => shell.kernel.requests.some(r => "SubmitPrompt" in r), "early Enter submitted once to open Room default agent")
  await until(() => doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")?.value === "after-default", "follow-up stays in box")
  const submits = shell.kernel.requests.filter(r => "SubmitPrompt" in r)
  assert.equal(submits.length, 1)
  const sent = (submits[0] as { SubmitPrompt: { session_id: string; target_agent_id: string; prompt: string } }).SubmitPrompt
  assert.equal(sent.session_id, "room-1")
  assert.equal(sent.target_agent_id, "agent-1")
  assert.equal(sent.prompt, "default-agent-msg")
})

test("row 2924 (R8g): early Enter pressed before startTerminalOs does NOT send to somebody else when the remembered agent is gone after loading", async t => {
  resetFloatingPromptRuntimeForTests()
  const storage = memoryStorage()

  const shell = await startDeferredShell(t, {
    lastPrincipal: "person-1",
    shell: roomOneAgentTwo,
    hidden: false,
    storage,
    // agent-2 is NOT in moreAgents, so after loading room-1 only has agent-1.
    beforeStart: ({ doc }) => {
      startEarlyPromptTyping(doc, { expectedPrincipal: "person-1" })
      browserType(doc, "gone-target")
      browserKey(doc, "Enter")
      browserType(doc, "still-here")
    },
  })
  const { doc } = shell
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")
  await shell.resolvePrincipal("person-1")
  await until(() => doc.querySelector("[data-prompt-input]") !== null, "PromptBar mounted")
  await new Promise(resolve => setTimeout(resolve, 150))
  const submits = shell.kernel.requests.filter(r => "SubmitPrompt" in r)
  assert.equal(submits.length, 0, "must NOT send to agent-1 when remembered agent-2 is gone")
  const input = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(input.value, "gone-target\nstill-here")
})

test("row 2924 (R8h): if an early Enter send is refused by the kernel, both the refused message and the follow-up text are preserved in the box", async t => {
  resetFloatingPromptRuntimeForTests()
  const storage = memoryStorage()
  const agentRef = { kernelId: id("k1"), sessionId: "room-1", agentId: "agent-1" }
  storage.write(focusKey("person-1"), { kind: "room", agent: agentRef })

  const shell = await startDeferredShell(t, {
    lastPrincipal: "person-1",
    shell: roomOneOpen,
    hidden: false,
    storage,
    beforeStart: ({ doc }) => {
      startEarlyPromptTyping(doc, { expectedPrincipal: "person-1" })
      browserType(doc, "early-send-msg-fix")
      browserKey(doc, "Enter")
      browserType(doc, "followup-draft-fix")
    },
  })
  const origSend = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = (async request => {
    if ("SubmitPrompt" in request) throw new Error("provider refused")
    return origSend(request)
  }) as typeof shell.kernel.send

  const { doc } = shell
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")
  await shell.resolvePrincipal("person-1")
  await until(() => doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")?.value === "early-send-msg-fix\n\nfollowup-draft-fix", "refused send preserves follow-up text")
  const input = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(input.value, "early-send-msg-fix\n\nfollowup-draft-fix")
})

test("row 2924 (R8i): early Enter without follow-up restores cursor focus on a shown prompt bar, while keeping a hidden bar closed", async t => {
  resetFloatingPromptRuntimeForTests()
  const shownStorage = memoryStorage()
  const agentRef = { kernelId: id("k1"), sessionId: "room-1", agentId: "agent-1" }
  shownStorage.write(focusKey("person-1"), { kind: "room", agent: agentRef })

  const shown = await startDeferredShell(t, {
    lastPrincipal: "person-1",
    shell: roomOneOpen,
    hidden: false,
    storage: shownStorage,
    beforeStart: ({ doc }) => {
      startEarlyPromptTyping(doc, { expectedPrincipal: "person-1" })
      browserType(doc, "quick-enter-only")
      browserKey(doc, "Enter")
    },
  })
  await until(() => shown.doc.documentElement.dataset.terminalBoot === "ready", "shown shell revealed")
  await shown.resolvePrincipal("person-1")
  await until(() => shown.kernel.requests.some(r => "SubmitPrompt" in r), "early Enter sent on shown bar")
  await new Promise(resolve => setTimeout(resolve, 60))
  const shownInput = shown.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(shownInput.value, "", "box cleared after early Enter send")
  assert.ok(shown.doc.activeElement === shownInput, `shown prompt bar restores cursor focus after early Enter without follow-up (got ${shown.doc.activeElement?.tagName ?? "null"})`)
  await shown.dispose()

  resetFloatingPromptRuntimeForTests()
  const hiddenStorage = memoryStorage()
  hiddenStorage.write(focusKey("person-1"), { kind: "room", agent: agentRef })
  const hidden = await startDeferredShell(t, {
    lastPrincipal: "person-1",
    shell: roomOneOpen,
    hidden: true,
    storage: hiddenStorage,
    beforeStart: ({ doc }) => {
      startEarlyPromptTyping(doc, { expectedPrincipal: "person-1" })
      browserType(doc, "hidden-enter-only")
      browserKey(doc, "Enter")
    },
  })
  await until(() => hidden.doc.documentElement.dataset.terminalBoot === "ready", "hidden shell revealed")
  await hidden.resolvePrincipal("person-1")
  await until(() => hidden.kernel.requests.some(r => "SubmitPrompt" in r), "early Enter sent on hidden bar")
  await new Promise(resolve => setTimeout(resolve, 60))
  const hiddenBar = hidden.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const hiddenInput = hidden.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(hiddenInput.value, "", "hidden bar box cleared after early Enter send")
  assert.notEqual(hiddenBar.dataset.desktopFloating, "true", "hidden desktop bar stays closed after early Enter without follow-up")
  assert.ok(hidden.doc.activeElement !== hiddenInput, "hidden desktop bar does not focus hidden input")
})

for (const more of [false, true]) {
  test(`row 2924 (R8j): follow-up typed after early Enter stays in the box in order while agents still load (typing goes on: ${more})`, async t => {
    resetFloatingPromptRuntimeForTests()
    const storage = memoryStorage()
    const agentRef = { kernelId: id("k1"), sessionId: "room-1", agentId: "agent-1" }
    storage.write(focusKey("person-1"), { kind: "room", agent: agentRef })
    const shell = await startDeferredShell(t, { lastPrincipal: "person-1", shell: roomOneOpen, storage, late: true })
    const { doc } = shell
    await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")
    browserType(doc, "first")
    browserKey(doc, "Enter")
    browserType(doc, "second")
    await shell.resolvePrincipal("person-1")
    await until(() => doc.querySelector("[data-prompt-input]") !== null, "PromptBar mounted")
    await act(async () => { await new Promise(r => setTimeout(r, 80)) })
    const box = () => doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    assert.equal(box().value, "second", "box shows follow-up text while waiting for agents to load")
    assert.equal(doc.activeElement, box(), "box has cursor focus while waiting for agents to load")
    if (more) {
      await act(async () => { browserType(doc, "XY") })
      assert.equal(box().value, "secondXY", "continued typing appends to follow-up in order")
    }
    await act(async () => {
      shell.kernel.setStatus(connected)
      await new Promise(r => setTimeout(r, 250))
    })
    const sent = shell.kernel.requests
      .filter(r => "SubmitPrompt" in r)
      .map(r => (r as { SubmitPrompt: { prompt: string } }).SubmitPrompt.prompt)
    assert.deepEqual(sent, ["first"], "first message is sent exactly once")
    assert.equal(box().value, more ? "secondXY" : "second", "follow-up text stays intact in exact order")
  })
}

test("row 2924 (R8k): changing room/agent while early Enter waits preserves both first message and follow-up without sending to the wrong agent", async t => {
  resetFloatingPromptRuntimeForTests()
  const storage = memoryStorage()
  const agentRef = { kernelId: id("k1"), sessionId: "room-1", agentId: "agent-1" }
  storage.write(focusKey("person-1"), { kind: "room", agent: agentRef })
  const twoRooms = openWindow(
    openWindow(initialShellState(), { id: "", kind: "room", title: "Other Room", kernel: "k1", roomId: "room-2" }),
    { id: "", kind: "room", title: "Demo App", kernel: "k1", roomId: "room-1" },
  )
  const shell = await startDeferredShell(t, {
    lastPrincipal: "person-1",
    shell: twoRooms,
    storage,
    late: true,
    beforeStart: ({ doc }) => {
      void doc
    },
  })
  shell.kernel.lateRoom = { id: "room-2", alias: "Other Room", agentId: "agent-2", listed: true }
  const origList = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = (async request => {
    const res = await origList(request) as Record<string, unknown>
    if ("ListRooms" in request || "GetRoomListSnapshot" in request) {
      const snap = (res.RoomListSnapshot as { snapshot?: { sessions?: unknown[] } } | undefined)?.snapshot
      if (snap && Array.isArray(snap.sessions) && !snap.sessions.some((s: unknown) => (s as { id?: string }).id === "room-2")) {
        snap.sessions = [
          ...snap.sessions,
          {
            id: "room-2",
            alias: "Other Room",
            project_id: "project-1",
            status: "Active",
            last_activity_at_ms: 2,
            agents: [{ id: "agent-2", alias: "other", provider: "codex", model: "gpt-6-luna", activity: { working: false, unread_idle_output: false, error: false } }],
            workflows: [],
          },
        ]
      }
    }
    return res
  }) as typeof shell.kernel.send
  const { doc } = shell
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")
  browserType(doc, "first")
  browserKey(doc, "Enter")
  browserType(doc, "second")
  await shell.resolvePrincipal("person-1")
  await until(() => doc.querySelector("[data-prompt-input]") !== null, "PromptBar mounted")
  await act(async () => { await new Promise(r => setTimeout(r, 60)) })
  await act(async () => { browserType(doc, "XY") })

  // Switch focus to room-2 while agents are still loading.
  const windows = [...doc.querySelectorAll<HTMLElement>("[data-window-id]")]
  const otherWindow = windows.find(win => win.textContent?.includes("Other Room"))
  assert.ok(otherWindow, "expected room-2 window to be mounted")
  await act(async () => {
    otherWindow.dispatchEvent(new doc.defaultView!.Event("pointerdown", { bubbles: true }))
    otherWindow.click()
    await new Promise(r => setTimeout(r, 60))
  })

  await act(async () => {
    shell.kernel.setStatus(connected)
    await new Promise(r => setTimeout(r, 250))
  })
  const sent = shell.kernel.requests.filter(r => "SubmitPrompt" in r)
  assert.equal(sent.length, 0, "must not send queued message to room-2 after switching window while loading")
  const boxText = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")?.value ?? ""
  const allSaved = [...storage.values.values()].map(v => String(v))
  const everywhere = [boxText, ...allSaved].join("\n")
  assert.ok(everywhere.includes("first"), "first message must not be lost when recipient changes")
  assert.ok(everywhere.includes("secondXY"), "follow-up text must not be lost when recipient changes")
})

test("row 2924 (R8l): unmounting PromptBar while early Enter waits persists both first message and follow-up", async t => {
  resetFloatingPromptRuntimeForTests()
  const storage = memoryStorage()
  const agentRef = { kernelId: id("k1"), sessionId: "room-1", agentId: "agent-1" }
  storage.write(focusKey("person-1"), { kind: "room", agent: agentRef })
  const shell = await startDeferredShell(t, { lastPrincipal: "person-1", shell: roomOneOpen, storage, late: true })
  const { doc } = shell
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")
  browserType(doc, "first")
  browserKey(doc, "Enter")
  browserType(doc, "second")
  await shell.resolvePrincipal("person-1")
  await until(() => doc.querySelector("[data-prompt-input]") !== null, "PromptBar mounted")
  await act(async () => { await new Promise(r => setTimeout(r, 60)) })
  await act(async () => { browserType(doc, "XY") })
  await shell.dispose()
  const allSaved = [...storage.values.values()].map(v => String(v)).join("\n")
  assert.ok(allSaved.includes("first"), "first message must be persisted if bar unmounts while waiting")
  assert.ok(allSaved.includes("secondXY"), "follow-up text must be persisted if bar unmounts while waiting")
})

test("row 2924 (R9): phone width (phoneMediaQuery) never starts early typing, keeps no sink or letters, and never sends on early Enter", async t => {
  resetFloatingPromptRuntimeForTests()
  const storage = memoryStorage()
  const agentRef = { kernelId: id("k1"), sessionId: "room-1", agentId: "agent-1" }
  storage.write(focusKey("person-1"), { kind: "room", agent: agentRef })

  const shell = await startDeferredShell(t, {
    lastPrincipal: "person-1",
    shell: roomOneOpen,
    storage,
    compact: true,
    late: true,
  })
  const { doc } = shell
  assert.equal(doc.defaultView?.matchMedia(phoneMediaQuery).matches, true, "test viewport matches phoneMediaQuery")
  await until(() => doc.documentElement.dataset.terminalBoot === "ready", "preview revealed")

  // Typing and pressing Enter before PromptBar mounts at phone width must never create a sink or buffer keys.
  browserType(doc, "early phone msg")
  browserKey(doc, "Enter")
  assert.equal(doc.querySelector("[data-early-prompt-sink]"), null, "phone width must never mount an early prompt sink")

  await shell.resolvePrincipal("person-1")
  await until(() => doc.querySelector("[data-prompt-input]") !== null, "PromptBar mounted")
  await act(async () => {
    shell.kernel.setStatus(connected)
    await new Promise(r => setTimeout(r, 200))
  })

  const input = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(input.value, "", "phone width must not hand off early letters into PromptBar")
  const sent = shell.kernel.requests.filter(r => "SubmitPrompt" in r)
  assert.equal(sent.length, 0, "phone width must never send an early Enter prompt")
})

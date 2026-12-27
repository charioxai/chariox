// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import {
  classifyReloadSafety,
  createPageUpdateWatcher,
  currentWebBuild,
  extractWebBuildFromHtml,
  notifyChunkLoadFailure,
  preparePageReloadEvent,
  webBuildAnnouncedEvent,
  type PageUpdateBusyState,
} from "./page-update.js"

const idleBusy = (): PageUpdateBusyState => ({
  hasOpenCall: false,
  hasAudibleBrowser: false,
  hasActiveAgentUi: false,
  hasOverlay: false,
})

function setupDom(build = "build-old-00000001", bodyHtml = ""): {
  readonly view: Window
  readonly doc: Document
} {
  const dom = new JSDOM(
    `<!doctype html><html><head><meta name="chariox-web-build" content="${build}"></head><body>${bodyHtml}</body></html>`,
    { url: "https://chariox.test/terminal" },
  )
  Object.defineProperty(dom.window.document, "hidden", { value: false, configurable: true })
  return { view: dom.window as unknown as Window, doc: dom.window.document }
}

function fakeTimers(startMs = 1_000) {
  let current = startMs
  let nextId = 1
  const pending = new Map<number, { readonly at: number; readonly run: () => void }>()
  return {
    now: () => current,
    setTimer: (run: () => void, delayMs: number) => {
      const id = nextId++
      pending.set(id, { at: current + delayMs, run })
      return () => { pending.delete(id) }
    },
    async advance(ms: number) {
      current += ms
      for (;;) {
        const due = [...pending.entries()]
          .filter(([, entry]) => entry.at <= current)
          .sort((a, b) => a[1].at - b[1].at)
        if (due.length === 0) break
        const [id, entry] = due[0]!
        pending.delete(id)
        entry.run()
        for (let i = 0; i < 10; i += 1) await Promise.resolve()
      }
    },
    count: () => pending.size,
  }
}

test("extracts web build id from meta tags in either attribute order", () => {
  assert.equal(
    extractWebBuildFromHtml('<meta name="chariox-web-build" content="abcdef0123456789">'),
    "abcdef0123456789",
  )
  assert.equal(
    extractWebBuildFromHtml('<meta content="fedcba9876543210" name="chariox-web-build">'),
    "fedcba9876543210",
  )
  assert.equal(extractWebBuildFromHtml("<html><body>no meta</body></html>"), null)
  const { doc } = setupDom("abcdef0123456789")
  assert.equal(currentWebBuild(doc), "abcdef0123456789")
})

test("reloads silently after quietSettleMs when a newer build is announced on an idle page", async () => {
  const { view, doc } = setupDom("build-old", '<div data-prompt-bar><textarea data-prompt-input></textarea></div>')
  const clock = fakeTimers()
  const events: string[] = []
  let reloads = 0
  let announce!: (build: string) => void

  const onPrepare = (event: Event) => {
    const detail = (event as CustomEvent<{ readonly waitUntil: (promise: Promise<unknown>) => void }>).detail
    detail.waitUntil(Promise.resolve().then(() => { events.push("prepare-event") }))
  }
  view.addEventListener(preparePageReloadEvent, onPrepare)

  const watcher = createPageUpdateWatcher({
    view,
    document: doc,
    getBusy: idleBusy,
    source: {
      subscribe: fn => { announce = fn; return () => {} },
      prepareReload: async () => { events.push("prepare-source") },
    },
    quietSettleMs: 3_000,
    staleDraftIdleMs: 60_000,
    now: clock.now,
    setTimer: clock.setTimer,
    fetchDocument: async () => ({
      ok: true,
      text: async () => '<html><head><meta name="chariox-web-build" content="build-new"></head></html>',
    }),
    reload: () => { events.push("reload"); reloads += 1 },
  })

  try {
    // Announcing the current build does nothing.
    announce("build-old")
    await clock.advance(5_000)
    assert.equal(reloads, 0)

    // Announcing a new build waits for quietSettleMs, runs prepare hooks, and reloads once.
    announce("build-new")
    await clock.advance(2_999)
    assert.equal(reloads, 0)
    await clock.advance(1)
    assert.equal(reloads, 1)
    assert.deepEqual(events, ["prepare-source", "prepare-event", "reload"])
    assert.equal(view.sessionStorage.getItem("chariox.page-update.attempted"), "build-new")
  } finally {
    watcher.dispose()
    view.removeEventListener(preparePageReloadEvent, onPrepare)
  }
})

test("waits while prompt has typed text, reloads promptly once cleared, and reloads after staleDraftIdleMs if left untouched", async () => {
  const { view, doc } = setupDom("build-old", '<div data-prompt-bar><textarea data-prompt-input></textarea></div>')
  const prompt = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  prompt.value = "Drafting an important message"
  const clock = fakeTimers()
  let reloads = 0

  const watcher = createPageUpdateWatcher({
    view,
    document: doc,
    getBusy: idleBusy,
    quietSettleMs: 3_000,
    staleDraftIdleMs: 900_000,
    now: clock.now,
    setTimer: clock.setTimer,
    fetchDocument: async () => ({
      ok: true,
      text: async () => '<meta name="chariox-web-build" content="build-new">',
    }),
    reload: () => { reloads += 1 },
  })

  try {
    view.dispatchEvent(new (view as unknown as { CustomEvent: typeof CustomEvent }).CustomEvent(webBuildAnnouncedEvent, { detail: { build: "build-new" } }))
    await clock.advance(60_000)
    assert.equal(reloads, 0, "must not reload while user has a recent typed draft")

    // Typing resets the stale-draft timer.
    prompt.dispatchEvent(new (view as unknown as { Event: typeof Event }).Event("input", { bubbles: true }))
    await clock.advance(899_999)
    assert.equal(reloads, 0, "activity resets staleDraftIdleMs")

    // Leaving the persisted prompt draft untouched for the full staleDraftIdleMs allows safe reload.
    await clock.advance(1)
    assert.equal(reloads, 1, "untouched persisted prompt draft reloads after staleDraftIdleMs")
  } finally {
    watcher.dispose()
  }

  // Clearing the typed draft reloads right after quietSettleMs.
  const { view: view2, doc: doc2 } = setupDom("build-old", '<div data-prompt-bar><textarea data-prompt-input></textarea></div>')
  const prompt2 = doc2.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  prompt2.value = "Sending soon"
  const clock2 = fakeTimers()
  let reloads2 = 0
  const watcher2 = createPageUpdateWatcher({
    view: view2,
    document: doc2,
    getBusy: idleBusy,
    quietSettleMs: 3_000,
    staleDraftIdleMs: 900_000,
    now: clock2.now,
    setTimer: clock2.setTimer,
    fetchDocument: async () => ({
      ok: true,
      text: async () => '<meta name="chariox-web-build" content="build-new">',
    }),
    reload: () => { reloads2 += 1 },
  })
  try {
    watcher2.announceBuild("build-new")
    await clock2.advance(10_000)
    assert.equal(reloads2, 0)
    prompt2.value = ""
    prompt2.dispatchEvent(new (view2 as unknown as { Event: typeof Event }).Event("input", { bubbles: true }))
    await clock2.advance(3_000)
    assert.equal(reloads2, 1, "clearing prompt draft triggers reload after quietSettleMs")
  } finally {
    watcher2.dispose()
  }
})

test("stays blocked on open call, playing audio, dictation, unpersisted input, modal, or active agent UI call even past staleDraftIdleMs", async () => {
  const { view, doc } = setupDom("build-old", '<div data-prompt-bar><textarea data-prompt-input></textarea></div><input id="settings-field" type="text">')
  const settingsField = doc.getElementById("settings-field") as HTMLInputElement
  let busy: PageUpdateBusyState = { ...idleBusy(), hasOpenCall: true }
  const clock = fakeTimers()
  let reloads = 0

  const watcher = createPageUpdateWatcher({
    view,
    document: doc,
    getBusy: () => busy,
    quietSettleMs: 3_000,
    staleDraftIdleMs: 60_000,
    now: clock.now,
    setTimer: clock.setTimer,
    fetchDocument: async () => ({
      ok: true,
      text: async () => '<meta name="chariox-web-build" content="build-new">',
    }),
    reload: () => { reloads += 1 },
  })

  try {
    watcher.announceBuild("build-new")
    await clock.advance(3_600_000)
    assert.equal(reloads, 0, "open call must never be interrupted")

    // Unpersisted input also blocks indefinitely.
    busy = idleBusy()
    settingsField.value = "unsaved form text"
    watcher.notifyBusyChanged()
    await clock.advance(3_600_000)
    assert.equal(reloads, 0, "unpersisted form input must never be lost")

    // Dictation / voice conversation / modal / audible browser / active agent UI all classify as blocked.
    settingsField.value = ""
    assert.equal(classifyReloadSafety(doc, { ...idleBusy(), hasAudibleBrowser: true }), "blocked")
    assert.equal(classifyReloadSafety(doc, { ...idleBusy(), hasActiveAgentUi: true }), "blocked")
    assert.equal(classifyReloadSafety(doc, { ...idleBusy(), hasOverlay: true }), "blocked")
    doc.querySelector("[data-prompt-bar]")!.setAttribute("data-dictating", "true")
    assert.equal(classifyReloadSafety(doc, idleBusy()), "blocked")
    doc.querySelector("[data-prompt-bar]")!.removeAttribute("data-dictating")

    // A focused Browser window / App view iframe blocks reload while focused, and unblocks once focus leaves.
    const iframe = doc.createElement("iframe")
    iframe.tabIndex = 0
    doc.body.append(iframe)
    iframe.focus()
    assert.equal(doc.activeElement, iframe)
    assert.equal(classifyReloadSafety(doc, idleBusy()), "blocked")
    iframe.blur()
    iframe.remove()

    // An open Browser window's address bar shows the loaded tab URL at rest and must not block auto-reload
    // unless the user is actively focused in it editing the address.
    const omnibox = doc.createElement("input")
    omnibox.className = "kernel-browser-omnibox"
    omnibox.value = "https://www.google.com/"
    doc.body.append(omnibox)
    assert.equal(classifyReloadSafety(doc, idleBusy()), "safe")
    omnibox.focus()
    assert.equal(classifyReloadSafety(doc, idleBusy()), "blocked")
    omnibox.blur()
    omnibox.remove()

    // Once unpersisted input is cleared and call is over, page reloads cleanly after quietSettleMs.
    settingsField.dispatchEvent(new (view as unknown as { Event: typeof Event }).Event("input", { bubbles: true }))
    await clock.advance(3_000)
    assert.equal(reloads, 1)
  } finally {
    watcher.dispose()
  }
})

test("guards against reload loops and skips reload while server is unreachable", async () => {
  const { view, doc } = setupDom("build-old")
  const clock = fakeTimers()
  let reloads = 0
  let serverMode: "502" | "no-meta" | "ok" = "502"
  let fetchCalls = 0

  const watcher = createPageUpdateWatcher({
    view,
    document: doc,
    getBusy: idleBusy,
    quietSettleMs: 1_000,
    now: clock.now,
    setTimer: clock.setTimer,
    fetchDocument: async () => {
      fetchCalls += 1
      if (serverMode === "502") return { ok: false, text: async () => "502 Bad Gateway" }
      if (serverMode === "no-meta") return { ok: true, text: async () => "<html><body>Sign in</body></html>" }
      return { ok: true, text: async () => '<meta name="chariox-web-build" content="build-new">' }
    },
    reload: () => { reloads += 1 },
  })

  try {
    watcher.announceBuild("build-new")
    await clock.advance(1_000)
    assert.equal(reloads, 0, "must not reload into a 502 error page")

    // Unrelated DOM mutations (e.g. streaming transcript text) during an outage must not storm fetches.
    const node = doc.createElement("div")
    doc.body.append(node)
    await Promise.resolve()
    await Promise.resolve()
    await clock.advance(5_000)
    assert.equal(reloads, 0)
    assert.equal(fetchCalls, 1, "DOM mutations during a 502 outage must not trigger extra fetches")

    serverMode = "no-meta"
    view.dispatchEvent(new (view as unknown as { Event: typeof Event }).Event("online"))
    await clock.advance(1_000)
    assert.equal(reloads, 0, "must not reload into an HTML page missing chariox-web-build meta")

    serverMode = "ok"
    view.dispatchEvent(new (view as unknown as { Event: typeof Event }).Event("online"))
    await clock.advance(1_000)
    assert.equal(reloads, 1, "reloads once server answers with the new build")

    // Loop guard: announcing the same target build again does not trigger a second reload.
    watcher.announceBuild("build-new")
    await clock.advance(5_000)
    assert.equal(reloads, 1, "sessionStorage loop guard blocks repeat reload for same targetBuild")
  } finally {
    watcher.dispose()
  }
})

test("deferred chunk load failure triggers an on-demand build check and reloads when a newer build is served", async () => {
  const { view, doc } = setupDom("build-old")
  const clock = fakeTimers()
  let reloads = 0
  let fetches = 0

  const watcher = createPageUpdateWatcher({
    view,
    document: doc,
    getBusy: idleBusy,
    quietSettleMs: 1_000,
    now: clock.now,
    setTimer: clock.setTimer,
    fetchDocument: async () => {
      fetches += 1
      return { ok: true, text: async () => '<meta name="chariox-web-build" content="build-new">' }
    },
    reload: () => { reloads += 1 },
  })

  try {
    notifyChunkLoadFailure()
    await Promise.resolve()
    await Promise.resolve()
    assert.equal(fetches, 1)
    assert.equal(watcher.pendingBuild(), "build-new")
    await clock.advance(1_000)
    assert.equal(reloads, 1)
  } finally {
    watcher.dispose()
  }
})

test("Enter-to-send programmatic composer and attachment clear reschedules to quietSettleMs without an input event", async () => {
  const { view, doc } = setupDom(
    "build-old",
    '<div data-prompt-bar data-draft-revision="1"><div data-prompt-attachments><span data-attachment-tile>photo.png</span></div><textarea data-prompt-input></textarea></div>',
  )
  const bar = doc.querySelector("[data-prompt-bar]")!
  const prompt = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const attachments = doc.querySelector("[data-prompt-attachments]")!
  prompt.value = "Send this with an attachment"
  const clock = fakeTimers()
  let reloads = 0

  const watcher = createPageUpdateWatcher({
    view,
    document: doc,
    getBusy: idleBusy,
    quietSettleMs: 3_000,
    staleDraftIdleMs: 900_000,
    now: clock.now,
    setTimer: clock.setTimer,
    fetchDocument: async () => ({
      ok: true,
      text: async () => '<meta name="chariox-web-build" content="build-new">',
    }),
    reload: () => { reloads += 1 },
  })

  try {
    watcher.announceBuild("build-new")
    await clock.advance(10_000)
    assert.equal(reloads, 0, "attachment tile blocks reload before send")

    // Simulate React's Enter-to-send handler running during bubble/async commit:
    // clears textarea.value programmatically, bumps data-draft-revision, and removes attachment tile with NO DOM input event.
    prompt.addEventListener("keydown", event => {
      event.preventDefault()
      queueMicrotask(() => {
        prompt.value = ""
        attachments.innerHTML = ""
        bar.setAttribute("data-draft-revision", "2")
      })
    })
    const KeyEventCtor = (view as unknown as { KeyboardEvent: typeof KeyboardEvent }).KeyboardEvent
    prompt.dispatchEvent(new KeyEventCtor("keydown", { key: "Enter", bubbles: true, cancelable: true }))
    // Flush the async commit + MutationObserver microtasks at t=now before advancing the fake clock.
    for (let i = 0; i < 6; i += 1) await Promise.resolve()
    await clock.advance(2_999)
    assert.equal(reloads, 0, "waits quietSettleMs after Enter-to-send clears composer")
    await clock.advance(1)
    assert.equal(reloads, 1, "reloads right after quietSettleMs instead of stalling or waiting 15 min")
  } finally {
    watcher.dispose()
  }
})

test("async removal of dictation, voice conversation pill, and Web Audio TTS data-speaking reschedules reload without user input", async () => {
  const cases = [
    {
      name: "dictation ends asynchronously",
      html: '<div data-prompt-bar data-dictating="true"><textarea data-prompt-input></textarea></div>',
      clear: (doc: Document) => { doc.querySelector("[data-prompt-bar]")!.removeAttribute("data-dictating") },
    },
    {
      name: "voice conversation pill unmounts asynchronously",
      html: '<div data-prompt-bar><span data-voice-conversation-pill>Live</span><textarea data-prompt-input></textarea></div>',
      clear: (doc: Document) => { doc.querySelector("[data-voice-conversation-pill]")!.remove() },
    },
    {
      name: "PromptSound Web Audio TTS finishes speaking",
      html: '<div data-prompt-bar><button data-action="toggle-mute" data-speaking="true"></button><textarea data-prompt-input></textarea></div>',
      clear: (doc: Document) => { doc.querySelector('[data-action="toggle-mute"]')!.removeAttribute("data-speaking") },
    },
  ]

  for (const scenario of cases) {
    const { view, doc } = setupDom("build-old", scenario.html)
    const clock = fakeTimers()
    let reloads = 0
    const watcher = createPageUpdateWatcher({
      view,
      document: doc,
      getBusy: idleBusy,
      quietSettleMs: 3_000,
      staleDraftIdleMs: 60_000,
      now: clock.now,
      setTimer: clock.setTimer,
      fetchDocument: async () => ({
        ok: true,
        text: async () => '<meta name="chariox-web-build" content="build-new">',
      }),
      reload: () => { reloads += 1 },
    })

    try {
      watcher.announceBuild("build-new")
      await clock.advance(120_000)
      assert.equal(reloads, 0, `${scenario.name}: must stay blocked while active`)

      scenario.clear(doc)
      for (let i = 0; i < 6; i += 1) await Promise.resolve()
      await clock.advance(2_999)
      assert.equal(reloads, 0, `${scenario.name}: waits full quietSettleMs after clearing`)
      await clock.advance(1)
      assert.equal(reloads, 1, `${scenario.name}: reloads automatically after clearing with no further user input`)
    } finally {
      watcher.dispose()
    }
  }
})

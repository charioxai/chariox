// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Notification banners stay visible during Talk (live voice conversation or active read-aloud speech,
// including in a popped-out window on the same origin), while notification chimes stay silent so they
// never sound into the agent's voice or microphone.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import type { LiveAudioDriver } from "./data/browser-live-audio.js"
import { mount, type FakeKernel } from "./shell-test-support.js"

const connected = { state: "ready", protocol: 1068 } as const
const settle = (ms = 40) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })

function fakeAudioDriver(): LiveAudioDriver {
  return {
    startDownlink() {
      return { playFrame() {}, stop() {} }
    },
    async startUplink() {
      return { stop() {} }
    },
  }
}

function installChimeSpy(t: { after(run: () => unknown): void }) {
  const globals = globalThis as { AudioContext?: unknown }
  const real = globals.AudioContext
  let chimes = 0
  const node = () => ({
    connect() {},
    start() {},
    stop() {},
    frequency: {
      setValueAtTime(freq: number) { if (freq === 880) chimes += 1 },
      exponentialRampToValueAtTime() {},
    },
    gain: { setValueAtTime() {}, exponentialRampToValueAtTime() {} },
  })
  globals.AudioContext = class {
    state = "running"
    currentTime = 0
    destination = {}
    createOscillator = node
    createGain = node
    close = async () => {}
  }
  t.after(() => { globals.AudioContext = real })
  return { count: () => chimes }
}

function installFakeBroadcastChannel(t: { after(run: () => unknown): void }) {
  const globals = globalThis as { BroadcastChannel?: unknown }
  const real = globals.BroadcastChannel
  const channels = new Map<string, Set<FakeChannel>>()
  class FakeChannel {
    readonly name: string
    onmessage: ((event: MessageEvent) => void) | null = null
    constructor(name: string) {
      this.name = name
      let set = channels.get(name)
      if (!set) { set = new Set(); channels.set(name, set) }
      set.add(this)
    }
    postMessage(data: unknown) {
      const peers = channels.get(this.name)
      if (!peers) return
      for (const peer of [...peers]) {
        if (peer === this) continue
        peer.onmessage?.({ data } as MessageEvent)
      }
    }
    close() {
      channels.get(this.name)?.delete(this)
    }
  }
  globals.BroadcastChannel = FakeChannel
  t.after(() => { globals.BroadcastChannel = real })
  return FakeChannel
}

function createMemoryClientStorage(): { readonly storage: import("@chariox/terminal-domain").ClientStorage; readonly raw: Map<string, string> } {
  const raw = new Map<string, string>()
  const storage: import("@chariox/terminal-domain").ClientStorage = {
    read(key) {
      const value = raw.get(key.name)
      return value === undefined ? undefined : key.parse(value)
    },
    write(key, value) {
      raw.set(key.name, key.serialize(value))
      return { saved: true }
    },
  }
  return { storage, raw }
}

let noticeSeq = 0
function makeNotice(id: string, title: string): Record<string, unknown> {
  noticeSeq += 1
  return {
    card_id: `notice:${id}`,
    session_id: "",
    snoozed_until_ms: null,
    delivery: "banner_and_sound",
    body: {
      notice: {
        card_type: "notify_person_notice_origin_agent",
        agent_id: `agent:${id}`,
        title,
        body: `Body for ${title}`,
        origin: "kernel",
        priority: "high",
        created_at_ms: 1_700_000_000_000 + noticeSeq * 1000,
        read: false,
        folded: 0,
        action: null,
      },
    },
  }
}

async function waitForBanner(doc: Document, titlePattern: RegExp): Promise<HTMLElement> {
  for (let i = 0; i < 120; i += 1) {
    const el = doc.querySelector<HTMLElement>("[data-notification-banner]")
    if (el && titlePattern.test(el.textContent ?? "")) return el
    await settle(20)
  }
  throw new Error(`Banner matching ${titlePattern} never appeared; current=${doc.querySelector("[data-notification-banner]")?.textContent ?? "none"}`)
}

async function pushNotices(kernel: FakeKernel, notices: Record<string, unknown>[]) {
  kernel.notices = notices
  await act(async () => { await kernel.pushResources() })
  await settle(40)
}

test("Live Talk silences queued notification chimes while keeping banners visible, and never chimes retroactively when Talk ends", async t => {
  const chimes = installChimeSpy(t)
  const shell = await mount(t, { voiceAudioDriver: fakeAudioDriver() })
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()
  await settle(60)

  // Baseline: a notice before Talk both shows and chimes once.
  const n1 = makeNotice("before-talk", "Before Talk")
  await pushNotices(shell.kernel, [n1])
  const b1 = await waitForBanner(shell.doc, /Before Talk/)
  assert.equal(b1.dataset.bannerSound, "on", "before Talk the banner is audible")
  assert.equal(chimes.count(), 1, "baseline notice plays one chime")
  await act(async () => { shell.doc.querySelector<HTMLElement>("[data-action='close-notification-banner']")?.click() })
  await settle(30)

  // Start Live Talk from the Prompt bar.
  const talkBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-voice-conversation']")
  assert.ok(talkBtn, "Prompt bar Talk button exists")
  await act(async () => { talkBtn.click() })
  await settle(60)
  assert.equal(shell.kernel.voiceConversations[0]?.op, "start", "Live Talk started")

  // Two notices arrive during Live Talk: both banners show visibly (second after first closes),
  // neither plays a notification chime, and data-banner-sound reports muted.
  const n2 = makeNotice("during-talk-1", "During Talk One")
  const n3 = makeNotice("during-talk-2", "During Talk Two")
  await pushNotices(shell.kernel, [n1, n2, n3])
  const b2 = await waitForBanner(shell.doc, /During Talk Two/)
  assert.equal(b2.dataset.bannerSound, "muted", "banner during Live Talk is muted")
  assert.equal(chimes.count(), 1, "first notice during Live Talk plays no chime")

  await act(async () => { shell.doc.querySelector<HTMLElement>("[data-action='close-notification-banner']")?.click() })
  const b3 = await waitForBanner(shell.doc, /During Talk One/)
  assert.equal(b3.dataset.bannerSound, "muted", "queued second banner rotating during Live Talk is muted")
  assert.equal(chimes.count(), 1, "queued second notice rotating during Live Talk plays no chime")

  // End Live Talk: notices that already showed silently during Talk do not chime retroactively.
  await act(async () => { talkBtn.click() })
  await settle(60)
  assert.equal(chimes.count(), 1, "ending Live Talk does not chime for earlier notices")

  // Dismiss b3, then a brand-new notice after Live Talk chimes again.
  await act(async () => { shell.doc.querySelector<HTMLElement>("[data-action='close-notification-banner']")?.click() })
  await settle(30)
  const n4 = makeNotice("after-talk", "After Talk")
  await pushNotices(shell.kernel, [n1, n2, n3, n4])
  const b4 = await waitForBanner(shell.doc, /After Talk/)
  assert.equal(b4.dataset.bannerSound, "on", "notice after Live Talk is audible again")
  assert.equal(chimes.count(), 2, "notice after Live Talk plays its chime")
})

test("Talk in a popped-out window silences notification chimes in the main window over BroadcastChannel", async t => {
  const FakeChannel = installFakeBroadcastChannel(t)
  const chimes = installChimeSpy(t)
  const shell = await mount(t, { voiceAudioDriver: fakeAudioDriver() })
  await act(async () => { shell.kernel.setStatus(connected) })
  await settle(60)

  // Baseline notice loads the banner host and chimes once.
  const n1 = makeNotice("pop-base", "Popout Baseline")
  await pushNotices(shell.kernel, [n1])
  await waitForBanner(shell.doc, /Popout Baseline/)
  assert.equal(chimes.count(), 1)
  await act(async () => { shell.doc.querySelector<HTMLElement>("[data-action='close-notification-banner']")?.click() })
  await settle(30)

  // A popped-out Room document starts Talk and announces it on the shared channel.
  const popoutChannel = new FakeChannel("chariox:active-talk-audio")
  t.after(() => { popoutChannel.close() })
  await act(async () => { popoutChannel.postMessage({ kind: "talk-audio", tabId: "popout-room-1", active: true }) })
  await settle(30)

  const n2 = makeNotice("pop-during", "During Popout Talk")
  await pushNotices(shell.kernel, [n1, n2])
  const b2 = await waitForBanner(shell.doc, /During Popout Talk/)
  assert.equal(b2.dataset.bannerSound, "muted", "main window banner is muted while pop-out Talk is active")
  assert.equal(chimes.count(), 1, "main window plays no chime while pop-out Talk is active")

  // Pop-out ends Talk (or closes): earlier notice does not chime retroactively, new notice chimes again.
  await act(async () => { popoutChannel.postMessage({ kind: "talk-audio", tabId: "popout-room-1", active: false }) })
  await settle(30)
  assert.equal(chimes.count(), 1, "ending pop-out Talk does not chime retroactively")
  await act(async () => { shell.doc.querySelector<HTMLElement>("[data-action='close-notification-banner']")?.click() })
  await settle(30)

  const n3 = makeNotice("pop-after", "After Popout Talk")
  await pushNotices(shell.kernel, [n1, n2, n3])
  const b3 = await waitForBanner(shell.doc, /After Popout Talk/)
  assert.equal(b3.dataset.bannerSound, "on", "main window banner is audible again after pop-out Talk ends")
  assert.equal(chimes.count(), 2, "new notice after pop-out Talk chimes")
})

test("First banner on startup/cold banner load does not chime even when an already-speaking pop-out replies AFTER the cleanup timeout", async t => {
  const { createElement } = await import("react")
  const { createRoot } = await import("react-dom/client")
  const { NotificationBanners } = await import("./notification-banner.js")
  const globals = globalThis as { BroadcastChannel?: unknown }
  const real = globals.BroadcastChannel
  const channels = new Map<string, Set<AsyncChannel>>()
  const timers = new Set<ReturnType<typeof setTimeout>>()
  class AsyncChannel {
    readonly name: string
    onmessage: ((event: MessageEvent) => void) | null = null
    closed = false
    constructor(name: string) {
      this.name = name
      let set = channels.get(name)
      if (!set) { set = new Set(); channels.set(name, set) }
      set.add(this)
    }
    postMessage(data: unknown) {
      const peers = channels.get(this.name)
      if (!peers) return
      for (const peer of [...peers]) {
        if (peer === this || peer.closed) continue
        // 45 ms per leg (90 ms round-trip) deliberately exceeds the 50 ms stale-claim cleanup window.
        const timer = setTimeout(() => {
          timers.delete(timer)
          if (!peer.closed) peer.onmessage?.({ data } as MessageEvent)
        }, 45)
        timers.add(timer)
      }
    }
    close() {
      this.closed = true
      channels.get(this.name)?.delete(this)
    }
  }
  globals.BroadcastChannel = AsyncChannel
  t.after(() => {
    for (const timer of timers) clearTimeout(timer)
    timers.clear()
    globals.BroadcastChannel = real
  })

  // Pop-out window is ALREADY running Talk (recorded its claim in shared origin storage and answers
  // talk-audio-query asynchronously) before NotificationBanners mounts (cold chunk load or reload).
  const { storage, raw } = createMemoryClientStorage()
  const popoutChannel = new AsyncChannel("chariox:active-talk-audio")
  let popoutTalking = true
  raw.set("chariox:active-talk-audio", JSON.stringify(["popout-already-talking"]))
  popoutChannel.onmessage = (event: MessageEvent) => {
    const data = event.data as { kind?: string } | null
    if (data?.kind === "talk-audio-query" && popoutTalking) {
      popoutChannel.postMessage({ kind: "talk-audio", tabId: "popout-already-talking", active: true })
    }
  }
  t.after(() => { popoutChannel.close() })

  const chimes = installChimeSpy(t)
  const kernelId = "k1" as import("@chariox/terminal-domain").KernelId
  const loaded = new Set<import("@chariox/terminal-domain").KernelId>([kernelId])
  const makeEntry = (id: string, title: string): import("./data/use-person-inbox.js").InboxEntry => ({
    key: `k1:notice:${id}`,
    kernel: { id: kernelId, name: "Machine", availability: { listed: true }, connectivity: { state: "connected" }, projects: [] } as never,
    reconnecting: false,
    roomTitle: null,
    answerable: false,
    muted: false,
    card: {
      kind: "notice",
      cardId: `notice:${id}`,
      roomId: "",
      snoozedUntilMs: null,
      origin: { kind: "chariox", label: "Chariox", appId: null, appName: null, agentId: null, agentName: null, roomTitle: null, itemTarget: null },
      delivery: "banner_and_sound",
      notice: {
        cardType: "notify_person_notice_origin_agent",
        agentId: `agent:${id}`,
        agentName: "Agent",
        title,
        body: `Body for ${title}`,
        link: null,
        origin: "kernel",
        priority: "high",
        createdAtMs: Date.now(),
        read: false,
        seenAtMs: null,
        folded: 0,
        action: null,
      },
    },
  })
  const firstEntry = makeEntry("pop-first-startup", "First Startup Notice")
  const targets = {
    openMessages: () => {},
    openPhone: () => {},
    openApp: () => false,
    openAssistant: () => false,
    openAccounts: () => {},
    openSoftwareUpdate: () => {},
    openRoom: async () => {},
    openNotifications: () => {},
    onMarkRead: () => {},
    onDismiss: () => {},
    turnOnBatterySaving: async () => false,
  }
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  const quiet = new Set<import("@chariox/terminal-domain").KernelId>()
  const emptySnap = { entries: [], loadedKernels: loaded, doNotDisturb: false, quietKernels: quiet }
  const firstSnap = { entries: [firstEntry], loadedKernels: loaded, doNotDisturb: false, quietKernels: quiet }

  // Mount NotificationBanners cold with the first queued notice already in `waiting` (exact cold-chunk / reload path).
  await act(async () => {
    root.render(createElement(NotificationBanners, {
      waiting: [emptySnap, firstSnap],
      entries: [firstEntry],
      loadedKernels: loaded,
      doNotDisturb: false,
      quietKernels: quiet,
      hidden: false,
      compact: false,
      targets,
      storage,
    }))
  })
  // Wait past BOTH the 50 ms cleanup window and the 90 ms delayed peer reply: zero chimes at any point.
  await settle(150)
  const b1 = host.querySelector<HTMLElement>("[data-notification-banner]")
  assert.ok(b1, "first banner shows visibly on startup")
  assert.equal(b1.dataset.bannerSound, "muted", "first banner stays muted even when peer reply arrives after cleanup timeout")
  assert.equal(chimes.count(), 0, "first banner must never chime when active reply arrives after cleanup timeout")
  assert.equal(raw.get("chariox:active-talk-audio"), JSON.stringify(["popout-already-talking"]), "slow peer's stored claim is restored upon confirmation")

  // Pop-out finishes Talk: first banner does not chime retroactively, next notice chimes normally.
  popoutTalking = false
  raw.set("chariox:active-talk-audio", "[]")
  await act(async () => { popoutChannel.postMessage({ kind: "talk-audio", tabId: "popout-already-talking", active: false }) })
  await settle(80)
  assert.equal(chimes.count(), 0, "ending pop-out Talk does not retroactively chime the first banner")

  await act(async () => { host.querySelector<HTMLElement>("[data-action='close-notification-banner']")?.click() })
  await settle(30)
  const secondEntry = makeEntry("pop-after-startup", "After Startup Popout Talk")
  await act(async () => {
    root.render(createElement(NotificationBanners, {
      waiting: [emptySnap, firstSnap],
      entries: [firstEntry, secondEntry],
      loadedKernels: loaded,
      doNotDisturb: false,
      quietKernels: quiet,
      hidden: false,
      compact: false,
      targets,
      storage,
    }))
  })
  await settle(40)
  assert.equal(chimes.count(), 1, "subsequent notice after pop-out Talk ends plays one chime")
})

test("Stale Talk claim from a crashed pop-out keeps the uncertain startup banner silent, prunes storage, and lets subsequent banners chime", async t => {
  const { createElement } = await import("react")
  const { createRoot } = await import("react-dom/client")
  const { NotificationBanners } = await import("./notification-banner.js")
  installFakeBroadcastChannel(t)
  const { storage, raw } = createMemoryClientStorage()
  raw.set("chariox:active-talk-audio", JSON.stringify(["crashed-popout-tab"]))
  const chimes = installChimeSpy(t)
  const kernelId = "k1" as import("@chariox/terminal-domain").KernelId
  const loaded = new Set<import("@chariox/terminal-domain").KernelId>([kernelId])
  const quiet = new Set<import("@chariox/terminal-domain").KernelId>()
  const makeIdleEntry = (id: string, title: string): import("./data/use-person-inbox.js").InboxEntry => ({
    key: `k1:notice:${id}`,
    kernel: { id: kernelId, name: "Machine", availability: { listed: true }, connectivity: { state: "connected" }, projects: [] } as never,
    reconnecting: false,
    roomTitle: null,
    answerable: false,
    muted: false,
    card: {
      kind: "notice",
      cardId: `notice:${id}`,
      roomId: "",
      snoozedUntilMs: null,
      origin: { kind: "chariox", label: "Chariox", appId: null, appName: null, agentId: null, agentName: null, roomTitle: null, itemTarget: null },
      delivery: "banner_and_sound",
      notice: {
        cardType: "notify_person_notice_origin_agent",
        agentId: `agent:${id}`,
        agentName: "Agent",
        title,
        body: `Body for ${title}`,
        link: null,
        origin: "kernel",
        priority: "high",
        createdAtMs: Date.now(),
        read: false,
        seenAtMs: null,
        folded: 0,
        action: null,
      },
    },
  })
  const firstEntry = makeIdleEntry("cold-uncertain", "Cold Uncertain Notice")
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })
  const emptySnap = { entries: [], loadedKernels: loaded, doNotDisturb: false, quietKernels: quiet }
  const firstSnap = { entries: [firstEntry], loadedKernels: loaded, doNotDisturb: false, quietKernels: quiet }
  const targets = {
    openMessages: () => {},
    openPhone: () => {},
    openApp: () => false,
    openAssistant: () => false,
    openAccounts: () => {},
    openSoftwareUpdate: () => {},
    openRoom: async () => {},
    openNotifications: () => {},
    onMarkRead: () => {},
    onDismiss: () => {},
    turnOnBatterySaving: async () => false,
  }
  await act(async () => {
    root.render(createElement(NotificationBanners, {
      waiting: [emptySnap, firstSnap],
      entries: [firstEntry],
      loadedKernels: loaded,
      doNotDisturb: false,
      quietKernels: quiet,
      hidden: false,
      compact: false,
      targets,
      storage,
    }))
  })
  await settle(90)
  assert.equal(chimes.count(), 0, "banner arriving during unresolved stored claim never chimes retroactively when cleanup runs")
  assert.equal(raw.get("chariox:active-talk-audio"), "[]", "stale crashed-tab entry is pruned from storage")

  // After stale-claim cleanup, a brand-new notice chimes normally.
  await act(async () => { host.querySelector<HTMLElement>("[data-action='close-notification-banner']")?.click() })
  await settle(20)
  const nextEntry = makeIdleEntry("after-prune", "After Stale Prune")
  await act(async () => {
    root.render(createElement(NotificationBanners, {
      waiting: [emptySnap, firstSnap],
      entries: [firstEntry, nextEntry],
      loadedKernels: loaded,
      doNotDisturb: false,
      quietKernels: quiet,
      hidden: false,
      compact: false,
      targets,
      storage,
    }))
  })
  await settle(30)
  const nextBanner = host.querySelector<HTMLElement>("[data-notification-banner]")
  assert.ok(nextBanner, "subsequent banner renders visibly")
  assert.equal(nextBanner.dataset.bannerSound, "on", "subsequent banner after stale-claim cleanup is audible")
  assert.equal(chimes.count(), 1, "subsequent banner after stale-claim cleanup chimes once")
})

test("Read-aloud silences notification chimes only while speaking, not while speaker stays idle", async t => {
  const chimes = installChimeSpy(t)
  let finishSpeech: (() => void) | null = null
  const voicePlayer = {
    play: async () => { await new Promise<void>(resolve => { finishSpeech = resolve }) },
    stop: () => { finishSpeech?.(); finishSpeech = null },
    unlock: () => {},
    close: async () => { finishSpeech?.(); finishSpeech = null },
  }
  const shell = await mount(t, { voiceAudioDriver: fakeAudioDriver(), voicePlayer })
  shell.kernel.voice.configured = true
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()
  await settle(60)

  // Baseline notice.
  const n1 = makeNotice("ra-base", "RA Baseline")
  await pushNotices(shell.kernel, [n1])
  await waitForBanner(shell.doc, /RA Baseline/)
  assert.equal(chimes.count(), 1)
  await act(async () => { shell.doc.querySelector<HTMLElement>("[data-action='close-notification-banner']")?.click() })
  await settle(30)

  // Turn speaker on (starts read_aloud in idle state).
  const muteBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-mute']")
  assert.ok(muteBtn, "Prompt bar speaker toggle exists")
  await act(async () => { muteBtn.click() })
  await settle(60)
  assert.ok(shell.kernel.voiceConversations.some(c => c.op === "read_aloud"), "read_aloud started")

  // While read_aloud is idle (not speaking), a notice still chimes.
  const n2 = makeNotice("ra-idle", "RA Idle Notice")
  await pushNotices(shell.kernel, [n1, n2])
  const b2 = await waitForBanner(shell.doc, /RA Idle Notice/)
  assert.equal(b2.dataset.bannerSound, "on", "idle speaker toggle does not mute notifications")
  assert.equal(chimes.count(), 2, "notice chimes while read_aloud is idle")
  await act(async () => { shell.doc.querySelector<HTMLElement>("[data-action='close-notification-banner']")?.click() })
  await settle(30)

  // While read_aloud is actively playing speech, notices show silently without chiming into the voice.
  await act(async () => {
    shell.kernel.emitVoiceConversation("voice-1", { kind: "audio", seq: 1, sample_rate_hz: 24_000, pcm_base64: btoa("\x01\x00\x02\x00") })
  })
  await settle(40)
  const n3 = makeNotice("ra-speaking", "RA Speaking Notice")
  await pushNotices(shell.kernel, [n1, n2, n3])
  const b3 = await waitForBanner(shell.doc, /RA Speaking Notice/)
  assert.equal(b3.dataset.bannerSound, "muted", "active read-aloud speech mutes notification banner")
  assert.equal(chimes.count(), 2, "no chime while read_aloud is speaking")

  // Once read_aloud speech finishes, brand-new notices chime again.
  await act(async () => { finishSpeech?.(); finishSpeech = null })
  await settle(40)
  assert.equal(chimes.count(), 2, "ending read_aloud speech does not chime retroactively")
  await act(async () => { shell.doc.querySelector<HTMLElement>("[data-action='close-notification-banner']")?.click() })
  await settle(30)
  const n4 = makeNotice("ra-after", "RA After Notice")
  await pushNotices(shell.kernel, [n1, n2, n3, n4])
  const b4 = await waitForBanner(shell.doc, /RA After Notice/)
  assert.equal(b4.dataset.bannerSound, "on", "notice after read_aloud speech is audible again")
  assert.equal(chimes.count(), 3, "notice after read_aloud speech chimes")
})

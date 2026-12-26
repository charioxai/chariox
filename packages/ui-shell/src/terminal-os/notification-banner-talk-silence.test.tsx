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

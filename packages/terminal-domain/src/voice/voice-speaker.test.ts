// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { ClientStorage } from "../platform/client-storage.js"
import type { FeedWatcher } from "../data/kernel-feed.js"
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import { readVoiceBargeInEnabled, voiceBargeInKey } from "./setup-choice.js"
import { createVoiceSpeakerController } from "./voice-speaker.js"

const kernelId = "k1" as KernelId
const ada = { kernelId, sessionId: "room-1", agentId: "ada" }
const bob = { kernelId, sessionId: "room-1", agentId: "bob" }

function fakes(options: { readonly refuse?: string } = {}) {
  const sent: Record<string, unknown>[] = []
  const feeds = new Map<string, FeedWatcher>()
  let started = 0
  const played: number[] = []
  let stops = 0
  const navigator = {
    async requestKernel(_kernel: KernelId, request: KernelRequest) {
      const command = (request as { VoiceConversation: { command: Record<string, unknown> } }).VoiceConversation.command
      sent.push(command)
      if (command.op === "read_aloud") {
        if (options.refuse) throw new Error(options.refuse)
        const target = command.target as { session_id: string; agent_id: string }
        return { VoiceConversation: { result: { event: "conversation", conversation: {
          conversation_id: `voice-${++started}`, target, agent_name: target.agent_id, engine: { kind: "read_aloud", service: "local" },
          state: "listening", speaker: true, started_at_unix_ms: 1,
        } } } }
      }
      return { VoiceConversation: { result: { event: "ended", conversation_id: command.conversation_id } } }
    },
    watchKernelFeed(_kernel: KernelId, _resource: string, params: Record<string, unknown>, watcher: FeedWatcher) {
      feeds.set(params.conversation_id as string, watcher)
      return () => { feeds.delete(params.conversation_id as string) }
    },
  }
  const player = { play: async (pcm: Uint8Array) => { played.push(pcm.length) }, stop() { stops++ }, close: async () => {} }
  return { sent, feeds, played, stops: () => stops, navigator, player }
}
const settle = () => new Promise(resolve => setTimeout(resolve, 0))

test("the unmuted speaker reads the focused agent aloud from the kernel and keeps it when the pane hides", async () => {
  const f = fakes()
  const speaker = createVoiceSpeakerController({ navigator: f.navigator, player: f.player })
  speaker.setFocusedAgent(ada)
  await settle()
  assert.deepEqual(f.sent, [], "muted by default: nothing is read")
  speaker.setMuted(false)
  await settle()
  assert.deepEqual(f.sent, [{ op: "read_aloud", target: { session_id: "room-1", agent_id: "ada" } }])
  f.feeds.get("voice-1")!.snapshot({ kind: "audio", seq: 0, sample_rate_hz: 22_050, pcm_base64: "AAAAAA==" }, "1")
  await settle()
  assert.deepEqual(f.played, [4], "the streamed sentence plays as PCM bytes")
  speaker.setFocusedAgent(null)
  await settle()
  assert.equal(f.sent.length, 1, "a hidden pane keeps the agent being read")
  assert.deepEqual(speaker.activeTarget(), ada)
})

test("switching agents and muting end the kernel's read-aloud at once", async () => {
  const f = fakes()
  const speaker = createVoiceSpeakerController({ navigator: f.navigator, player: f.player })
  speaker.setMuted(false)
  speaker.setFocusedAgent(ada)
  await settle()
  speaker.setFocusedAgent(bob)
  await settle()
  assert.deepEqual(f.sent.slice(1), [
    { op: "end", conversation_id: "voice-1" },
    { op: "read_aloud", target: { session_id: "room-1", agent_id: "bob" } },
  ])
  assert.ok(!f.feeds.has("voice-1"), "the old agent's feed is closed")
  speaker.setMuted(true)
  await settle()
  assert.deepEqual(f.sent.at(-1), { op: "end", conversation_id: "voice-2" })
  assert.ok(f.stops() >= 2, "muting stops what is playing")
  assert.equal(f.feeds.size, 0)
})

test("a machine without speech output asks for setup instead of failing silently", async () => {
  const f = fakes({ refuse: "No voice service is configured. Choose a voice service in Settings -> Voice, then try again." })
  const setups: KernelId[] = []
  const speaker = createVoiceSpeakerController({ navigator: f.navigator, player: f.player, onSetupNeeded: kernel => setups.push(kernel) })
  speaker.setFocusedAgent(ada)
  speaker.setMuted(false)
  await settle()
  assert.deepEqual(setups, [kernelId])
})

test("talking over a reply silences the rest of it, and the agent's next reply is read aloud again", async () => {
  const f = fakes()
  const speaker = createVoiceSpeakerController({ navigator: f.navigator, player: f.player })
  speaker.setFocusedAgent(ada)
  speaker.setMuted(false)
  await settle()
  const feed = f.feeds.get("voice-1")!
  feed.snapshot({ kind: "caption", line: 0, speaker: "voice", text: "First." }, "1")
  feed.snapshot({ kind: "audio", seq: 0, sample_rate_hz: 22_050, pcm_base64: "AAAA" }, "2")
  speaker.stopNow()
  feed.snapshot({ kind: "caption", line: 0, speaker: "voice", text: "First. Second." }, "3")
  feed.snapshot({ kind: "audio", seq: 1, sample_rate_hz: 22_050, pcm_base64: "AAAA" }, "4")
  await settle()
  assert.equal(f.played.length, 1, "the interrupted reply's later sentence stays silent")
  feed.snapshot({ kind: "caption", line: 1, speaker: "voice", text: "Next reply." }, "5")
  feed.snapshot({ kind: "audio", seq: 2, sample_rate_hz: 22_050, pcm_base64: "AAAA" }, "6")
  await settle()
  assert.equal(f.played.length, 2, "the next reply plays")
})

test("mute stops audio still playing after the kernel ended the read-aloud", async () => {
  const f = fakes()
  const speaker = createVoiceSpeakerController({ navigator: f.navigator, player: f.player })
  speaker.setFocusedAgent(ada)
  speaker.setMuted(false)
  await settle()
  const feed = f.feeds.get("voice-1")!
  feed.snapshot({ kind: "audio", seq: 0, sample_rate_hz: 22_050, pcm_base64: "AAAA" }, "1")
  feed.snapshot({ kind: "ended", reason: "You ended the conversation." }, "2")
  const stops = f.stops()
  speaker.setMuted(true)
  assert.ok(f.stops() > stops, "the player stops although the feed already ended")
})

test("row 1360: non-setup read-aloud ended reasons like voice_quota report onError, while normal closures stay silent", async () => {
  const f = fakes()
  const errors: unknown[] = []
  const setups: KernelId[] = []
  const speaker = createVoiceSpeakerController({
    navigator: f.navigator,
    player: f.player,
    onError: error => errors.push(error),
    onSetupNeeded: kernel => setups.push(kernel),
  })
  speaker.setFocusedAgent(ada)
  speaker.setMuted(false)
  await settle()
  f.feeds.get("voice-1")!.snapshot({
    kind: "ended",
    reason: "code=voice_quota: The voice service quota or rate limit was reached. Check your account quota or rate limits, then try again.",
  }, "1")
  assert.equal(setups.length, 0)
  assert.equal(errors.length, 1)
  assert.match(errors[0] instanceof Error ? errors[0].message : String(errors[0]), /voice_quota|quota or rate limit/i)

  // Normal expected closures stay silent.
  speaker.setFocusedAgent(bob)
  await settle()
  f.feeds.get("voice-2")!.snapshot({ kind: "ended", reason: "The speaker follows another agent now." }, "2")
  assert.equal(errors.length, 1, "expected speaker handoff end stays silent")
})

test("Row 1248: swiping Home mid-answer lets the running answer finish, then switches to Home when Home answers", async () => {
  const f = fakes()
  const resolvers: Array<() => void> = []
  f.player.play = async (pcm: Uint8Array) => {
    f.played.push(pcm.length)
    await new Promise<void>(resolve => { resolvers.push(resolve) })
  }
  const home = { kernelId, sessionId: "home-1", agentId: "assistant" }
  const speaker = createVoiceSpeakerController({ navigator: f.navigator, player: f.player })
  speaker.setMuted(false)
  speaker.setFocusedAgent(ada)
  await settle()

  const adaFeed = f.feeds.get("voice-1")!
  adaFeed.snapshot({ kind: "state", state: "speaking" }, "1")
  adaFeed.snapshot({ kind: "audio", seq: 0, sample_rate_hz: 22_050, pcm_base64: "AAAAAA==" }, "2")
  await settle()
  assert.equal(speaker.isSpeaking(), true)
  const stopsBeforeSwipe = f.stops()

  // Swiping Home focuses Home Assistant while Ada is still speaking: Ada's reading MUST continue.
  speaker.setFocusedAgent(home)
  await settle()
  assert.equal(f.stops(), stopsBeforeSwipe, "focusing Home mid-answer must not stop audio playback")
  assert.equal(f.sent.length, 1, "focusing Home mid-answer must not end Ada's read_aloud stream yet")

  // Subsequent sentence of Ada's ongoing answer still plays cleanly.
  adaFeed.snapshot({ kind: "audio", seq: 1, sample_rate_hz: 22_050, pcm_base64: "BBBBBB==" }, "3")
  await settle()
  assert.equal(f.played.length, 2, "later sentences of the running answer still play after swiping Home")

  // Once Ada finishes its answer (state=listening + scheduled audio completes), speaker hands over to Home.
  adaFeed.snapshot({ kind: "state", state: "listening" }, "4")
  while (resolvers.length > 0) resolvers.shift()!()
  await settle()
  await settle()
  assert.deepEqual(f.sent.slice(1), [
    { op: "end", conversation_id: "voice-1" },
    { op: "read_aloud", target: { session_id: "home-1", agent_id: "assistant" } },
  ])

  // When Home then answers, Home is read aloud.
  f.feeds.get("voice-2")!.snapshot({ kind: "audio", seq: 0, sample_rate_hz: 22_050, pcm_base64: "CCCCCC==" }, "1")
  await settle()
  assert.equal(f.played.length, 3, "Home's answer is read aloud once Ada finished")
  while (resolvers.length > 0) resolvers.shift()!()
})

test("Row 2567: read-aloud voice interruption defaults OFF and ignores stale v1 enabled values", () => {
  const values = new Map<string, unknown>()
  const storage: ClientStorage = {
    read: key => values.get(key.name) as never,
    write: (key, value) => { values.set(key.name, value); return { saved: true } },
  }
  assert.equal(readVoiceBargeInEnabled(storage, "owner"), false, "unset preference defaults OFF")

  // A phone upgraded from an earlier build may still carry the old v1 key set to "enabled".
  values.set("chariox.os.v1.voice-barge-in.owner", "enabled")
  assert.equal(
    readVoiceBargeInEnabled(storage, "owner"),
    false,
    "stale v1 enabled value must not keep spurious read-aloud barge-in alive",
  )

  // Explicit opt-in on the current key enables it, and turning it back off disables it.
  storage.write(voiceBargeInKey("owner"), "enabled")
  assert.equal(readVoiceBargeInEnabled(storage, "owner"), true, "explicit opt-in enables barge-in")
  storage.write(voiceBargeInKey("owner"), "disabled")
  assert.equal(readVoiceBargeInEnabled(storage, "owner"), false, "explicit opt-out disables barge-in")
})

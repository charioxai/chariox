// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import type { LiveAudioDriver } from "./data/browser-live-audio.js"
import { mount } from "./shell-test-support.js"

const connected = { state: "ready", protocol: 1041 } as const
const settle = (ms = 40) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })

function fakeAudioDriver() {
  let onChunk: ((samples: Float32Array, rate: number) => void) | null = null
  let uplinkStops = 0
  let downlinkStops = 0
  const played: { readonly length: number; readonly rate: number }[] = []
  const driver: LiveAudioDriver = {
    startDownlink() {
      return {
        playFrame(samples, rate) { played.push({ length: samples.length, rate }) },
        stop() { downlinkStops += 1 },
      }
    },
    async startUplink(cb) {
      onChunk = cb
      return {
        stop() {
          uplinkStops += 1
          if (onChunk === cb) onChunk = null
        },
      }
    },
  }
  return {
    driver,
    emitMic: (samples: Float32Array, rate = 16_000) => { onChunk?.(samples, rate) },
    isCapturing: () => onChunk !== null,
    get uplinkStops() { return uplinkStops },
    get downlinkStops() { return downlinkStops },
    played,
  }
}

test("Row 1248: Prompt bar Talk button starts a live voice conversation, renders floating pill with live state/captions/controls across window switches, and ends cleanly", async t => {
  const audio = fakeAudioDriver()
  const shell = await mount(t, { voiceAudioDriver: audio.driver })
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()
  await settle(60)

  // 1. Talk entry exists in the Prompt bar toolbar beside Mute and Mic.
  const talkBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-voice-conversation']")
  assert.ok(talkBtn, "Prompt bar renders Talk button (toggle-voice-conversation)")
  assert.equal(talkBtn.disabled, false, "Talk button is enabled when a Room agent is focused")
  assert.equal(talkBtn.getAttribute("aria-pressed"), "false")

  // 2. Clicking Talk sends VoiceConversation.start, starts mic capture, and mounts the floating pill.
  await act(async () => { talkBtn.click() })
  await settle(60)
  assert.equal(shell.kernel.voiceConversations[0]?.op, "start", "clicking Talk dispatches VoiceConversation.start")
  assert.equal(audio.isCapturing(), true, "live voice conversation starts mic uplink")
  assert.equal(talkBtn.getAttribute("aria-pressed"), "true")

  const pill = () => shell.doc.querySelector<HTMLElement>("[data-voice-conversation-pill]")
  assert.ok(pill(), "floating voice conversation pill renders while active")
  assert.equal(pill()!.dataset.voiceState, "listening")
  assert.match(pill()!.textContent ?? "", /Listening/)

  // 3. Uplink PCM frames stream to the kernel; live captions, state transitions, audio, and barge-in stop_playback drive the pill.
  await act(async () => { audio.emitMic(new Float32Array(640).fill(0.25), 16_000) })
  await settle(30)
  assert.ok(shell.kernel.voiceConversations.some(cmd => cmd.op === "push_audio"), "mic frames stream as push_audio")

  await act(async () => {
    shell.kernel.emitVoiceConversation("voice-1", { kind: "state", state: "speaking" })
    shell.kernel.emitVoiceConversation("voice-1", { kind: "caption", line: 1, speaker: "person", text: "Check the build." })
    shell.kernel.emitVoiceConversation("voice-1", { kind: "caption", line: 2, speaker: "voice", text: "The build is green." })
    shell.kernel.emitVoiceConversation("voice-1", { kind: "audio", seq: 1, sample_rate_hz: 24_000, pcm_base64: btoa("\x01\x00\x02\x00") })
  })
  await settle(30)
  assert.equal(pill()!.dataset.voiceState, "speaking")
  assert.match(pill()!.querySelector("[data-voice-captions]")?.textContent ?? "", /Check the build\./)
  assert.match(pill()!.querySelector("[data-voice-captions]")?.textContent ?? "", /The build is green\./)
  assert.equal(audio.played.length, 1, "downlink audio frame plays")

  await act(async () => {
    shell.kernel.emitVoiceConversation("voice-1", { kind: "stop_playback" })
  })
  await settle(20)
  assert.equal(audio.downlinkStops, 1, "barge-in stop_playback halts downlink audio")

  // 4. Floating pill stays visible when switching to another window (Voice everywhere).
  await shell.click("[data-dock-item='files']")
  await settle(30)
  assert.ok(pill(), "floating voice conversation pill remains visible across window switches")

  // 5. Mic mute & speaker toggle controls work inside the pill.
  const micMuteBtn = pill()!.querySelector<HTMLButtonElement>("[data-action='voice-conversation-mute']")!
  const speakerBtn = pill()!.querySelector<HTMLButtonElement>("[data-action='voice-conversation-speaker']")!
  assert.ok(micMuteBtn && speakerBtn, "pill exposes mic mute and speaker controls")

  const pushesBeforeMute = shell.kernel.voiceConversations.filter(cmd => cmd.op === "push_audio").length
  await act(async () => { micMuteBtn.click() })
  await settle(20)
  assert.equal(micMuteBtn.getAttribute("aria-pressed"), "true")
  await act(async () => { audio.emitMic(new Float32Array(640).fill(0.5), 16_000) })
  await settle(20)
  assert.equal(shell.kernel.voiceConversations.filter(cmd => cmd.op === "push_audio").length, pushesBeforeMute, "muted mic sends no push_audio frames")

  await act(async () => { speakerBtn.click() })
  await settle(30)
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "true")
  assert.ok(shell.kernel.voiceConversations.some(cmd => cmd.op === "set_speaker" && cmd.speaker === false), "speaker toggle dispatches set_speaker(false)")

  // 6. Clicking End tears down the conversation, stops mic uplink, removes the pill, and sends VoiceConversation.end.
  const endBtn = pill()!.querySelector<HTMLButtonElement>("[data-action='voice-conversation-end']")!
  await act(async () => { endBtn.click() })
  await settle(40)
  assert.ok(pill() === null, "pill unmounts after ending conversation")
  assert.equal(audio.isCapturing(), false, "mic uplink stopped on end")
  assert.ok(shell.kernel.voiceConversations.some(cmd => cmd.op === "end" && cmd.conversation_id === "voice-1"), "End sends VoiceConversation.end")
  assert.equal(talkBtn.getAttribute("aria-pressed"), "false")
})

test("Row 1248 (phone compact): Talk entry works in phone layout and surfaces kernel refusal cleanly", async t => {
  const audio = fakeAudioDriver()
  const shell = await mount(t, { compact: true, voiceAudioDriver: audio.driver })
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()
  await settle(60)

  const talkBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-voice-conversation']")
  assert.ok(talkBtn, "phone prompt bar renders Talk button")

  // Simulate kernel refusing start -> plain-language toast shown, no stuck pill.
  const origSend = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async <T,>(req: Parameters<typeof origSend>[0]): Promise<T> => {
    if ("VoiceConversation" in req) throw new Error("Voice conversation unavailable right now.")
    return origSend<T>(req)
  }
  await act(async () => { talkBtn.click() })
  await settle(40)
  assert.ok(shell.doc.querySelector("[data-voice-conversation-pill]") === null)
  assert.match(shell.doc.querySelector(".toast")?.textContent ?? "", /Voice conversation unavailable right now\./)
})

test("Row 1248: step-by-step badge, mic permission error stays captioned, and in-flight start cancelled by unmount ends cleanly", async t => {
  const failingMicDriver: LiveAudioDriver = {
    startDownlink() { return { playFrame() {}, stop() {} } },
    async startUplink() { throw new Error("Microphone permission denied.") },
  }
  const shell = await mount(t, { voiceAudioDriver: failingMicDriver })
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()
  await settle(60)

  const talkBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-voice-conversation']")!
  await act(async () => { talkBtn.click() })
  await settle(60)

  await act(async () => {
    shell.kernel.emitVoiceConversation("voice-1", {
      kind: "ready",
      conversation: {
        conversation_id: "voice-1",
        target: { session_id: "room-1", agent_id: "agent-1" },
        agent_name: "Alpha",
        state: "listening",
        engine: { kind: "step_by_step", reason: "No live voice key" },
        speaker: true,
        started_at_unix_ms: 1000,
      },
    })
    shell.kernel.emitVoiceConversation("voice-1", { kind: "caption", line: 1, speaker: "voice", text: "Captions still work." })
  })
  await settle(30)

  const pill = shell.doc.querySelector<HTMLElement>("[data-voice-conversation-pill]")!
  assert.equal(pill.dataset.voiceEngine, "step_by_step")
  assert.match(pill.querySelector(".voice-pill-mode")?.textContent ?? "", /Step-by-step/)
  assert.match(pill.querySelector("[data-voice-mic-error]")?.textContent ?? "", /Microphone permission denied\./)
  assert.match(pill.querySelector("[data-voice-captions]")?.textContent ?? "", /Captions still work\./)

  // End the first session, then verify an in-flight start cancelled by starting dictation sends VoiceConversation.end
  // as soon as the kernel's start reply arrives instead of leaking a live voice session.
  await act(async () => { pill.querySelector<HTMLButtonElement>("[data-action='voice-conversation-end']")!.click() })
  await settle(30)

  let releaseStart!: (value: unknown) => void
  const origSend = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = <T,>(req: Parameters<typeof origSend>[0]): Promise<T> => {
    if ("VoiceConversation" in req && (req.VoiceConversation as { command?: { op?: string } }).command?.op === "start") {
      return new Promise(resolve => { releaseStart = resolve as (value: unknown) => void }) as Promise<T>
    }
    return origSend<T>(req)
  }

  await act(async () => { talkBtn.click() })
  await settle(20)
  // Start dictation while Talk's start() is still awaiting the kernel response.
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-microphone']")!.click() })
  await settle(20)
  await act(async () => {
    releaseStart({
      VoiceConversation: {
        result: {
          event: "conversation",
          conversation: {
            conversation_id: "voice-late",
            target: { session_id: "room-1", agent_id: "agent-1" },
            agent_name: "Alpha",
            state: "listening",
            engine: { kind: "live", provider_id: "openai", stand_in: true },
            speaker: true,
            started_at_unix_ms: 2000,
          },
        },
      },
    })
    await new Promise(resolve => setTimeout(resolve, 40))
  })
  assert.ok(shell.doc.querySelector("[data-voice-conversation-pill]") === null, "cancelled in-flight start does not mount pill")
  assert.ok(
    shell.kernel.voiceConversations.some(cmd => cmd.op === "end" && cmd.conversation_id === "voice-late"),
    "late-resolving start after cancellation immediately ends the kernel conversation",
  )
})

test("Row 1248: unmuted read-aloud suspends during Talk and resumes automatically after Talk ends", async t => {
  const audio = fakeAudioDriver()
  const playedReadAloud: number[] = []
  let playerStops = 0
  const voicePlayer = {
    async play(pcm: Uint8Array) { playedReadAloud.push(pcm.byteLength) },
    stop() { playerStops += 1 },
    unlock() {},
    async close() {},
  }
  const shell = await mount(t, { voiceAudioDriver: audio.driver, voicePlayer })
  shell.kernel.voice.configured = true
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()
  await settle(60)

  // 1. Unmute the prompt speaker -> kernel read_aloud starts (voice-1).
  const muteBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-mute']")!
  const talkBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-voice-conversation']")!
  await act(async () => { muteBtn.click() })
  await settle(60)
  assert.equal(muteBtn.getAttribute("aria-pressed"), "false", "speaker is unmuted")
  assert.equal(shell.kernel.voiceConversations.filter(c => c.op === "read_aloud").length, 1, "unmute starts initial read_aloud")

  // 2. Start Talk -> kernel starts voice-2 and replaces read-aloud (voice-1 ended).
  await act(async () => { talkBtn.click() })
  await settle(60)
  await act(async () => {
    shell.kernel.emitVoiceConversation("voice-1", { kind: "ended", reason: "replaced" })
  })
  await settle(30)
  assert.ok(shell.doc.querySelector("[data-voice-conversation-pill]"), "Talk pill is active")
  assert.equal(muteBtn.getAttribute("aria-pressed"), "false", "speaker button keeps the person's unmuted choice during Talk")
  assert.ok(playerStops >= 1, "read-aloud playback stopped when Talk started")

  // 3. End Talk -> read-aloud automatically resumes with a fresh feed (voice-3) and plays the next reply aloud.
  await act(async () => {
    shell.doc.querySelector<HTMLButtonElement>("[data-action='voice-conversation-end']")!.click()
  })
  await settle(60)
  assert.ok(shell.doc.querySelector("[data-voice-conversation-pill]") === null, "Talk pill closed")
  const readAlouds = shell.kernel.voiceConversations.filter(c => c.op === "read_aloud")
  assert.equal(readAlouds.length, 2, "ending Talk automatically opens a fresh read_aloud feed for the focused agent")

  await act(async () => {
    shell.kernel.emitVoiceConversation("voice-3", { kind: "audio", seq: 1, sample_rate_hz: 24_000, pcm_base64: btoa("\x01\x00\x02\x00") })
  })
  await settle(40)
  assert.equal(playedReadAloud.length, 1, "subsequent reply after Talk ends plays aloud without toggling mute")
})

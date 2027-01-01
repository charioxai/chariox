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

test("Row 1248: Prompt bar Talk button starts a live voice conversation with no pill, shows state on the Talk icon, uses Prompt bar speaker/mic icons, and ends on second press", async t => {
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

  // 2. Clicking Talk sends VoiceConversation.start, starts mic capture, and renders NO floating pill.
  await act(async () => { talkBtn.click() })
  await settle(60)
  assert.equal(shell.kernel.voiceConversations[0]?.op, "start", "clicking Talk dispatches VoiceConversation.start")
  assert.equal(audio.isCapturing(), true, "live voice conversation starts mic uplink")
  assert.equal(talkBtn.getAttribute("aria-pressed"), "true")
  assert.equal(talkBtn.dataset.voiceState, "listening")
  assert.equal(shell.doc.querySelector("[data-voice-conversation-pill]"), null, "no floating pill is rendered")

  // 3. Uplink PCM frames stream to the kernel; state transitions, audio, and barge-in stop_playback drive the Talk icon & downlink.
  await act(async () => { audio.emitMic(new Float32Array(640).fill(0.25), 16_000) })
  await settle(30)
  assert.ok(shell.kernel.voiceConversations.some(cmd => cmd.op === "push_audio"), "mic frames stream as push_audio")

  await act(async () => {
    shell.kernel.emitVoiceConversation("voice-1", { kind: "state", state: "speaking" })
    shell.kernel.emitVoiceConversation("voice-1", { kind: "audio", seq: 1, sample_rate_hz: 24_000, pcm_base64: btoa("\x01\x00\x02\x00") })
  })
  await settle(30)
  assert.equal(talkBtn.dataset.voiceState, "speaking")
  assert.equal(talkBtn.dataset.voiceSpeaker, "on")
  assert.equal(talkBtn.querySelectorAll(".voice-bar").length, 5, "Talk icon keeps five waveform bars without extra text or elements")
  assert.equal(audio.played.length, 1, "downlink audio frame plays")

  await act(async () => {
    shell.kernel.emitVoiceConversation("voice-1", { kind: "stop_playback" })
  })
  await settle(20)
  assert.equal(audio.downlinkStops, 1, "barge-in stop_playback halts downlink audio")

  // 3b. While reconnecting, Talk leaves "speaking", shows "Reconnecting", and returns to "listening" once recovered.
  await act(async () => {
    shell.kernel.emitVoiceConversation("voice-1", { kind: "state", state: "reconnecting" })
  })
  await settle(20)
  assert.equal(talkBtn.dataset.voiceState, "reconnecting")
  assert.equal(talkBtn.dataset.tooltip, "Reconnecting — press to end")
  await act(async () => {
    shell.kernel.emitVoiceConversation("voice-1", { kind: "state", state: "listening" })
  })
  await settle(20)
  assert.equal(talkBtn.dataset.voiceState, "listening")

  // 4. Talk stays active when switching to another window (Voice everywhere).
  await shell.click("[data-dock-item='files']")
  await settle(30)
  assert.equal(talkBtn.getAttribute("aria-pressed"), "true", "Talk remains active across window switches")

  // 5. Prompt bar microphone & speaker icons control mic mute and output mute during Talk.
  const micMuteBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-microphone']")!
  const speakerBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-mute']")!
  assert.ok(micMuteBtn && speakerBtn, "Prompt bar exposes mic mute and speaker controls")

  const pushesBeforeMute = shell.kernel.voiceConversations.filter(cmd => cmd.op === "push_audio").length
  await act(async () => { micMuteBtn.click() })
  await settle(20)
  assert.equal(micMuteBtn.getAttribute("aria-pressed"), "true")
  assert.equal(micMuteBtn.dataset.voiceMicMuted, "true")
  await act(async () => { audio.emitMic(new Float32Array(640).fill(0.5), 16_000) })
  await settle(20)
  assert.equal(shell.kernel.voiceConversations.filter(cmd => cmd.op === "push_audio").length, pushesBeforeMute, "muted mic sends no push_audio frames")

  await act(async () => { speakerBtn.click() })
  await settle(30)
  assert.equal(speakerBtn.getAttribute("aria-pressed"), "true")
  assert.equal(talkBtn.dataset.voiceSpeaker, "muted", "Talk icon reflects muted speaker so speaking-while-muted differs from audible speaking")
  assert.ok(shell.kernel.voiceConversations.some(cmd => cmd.op === "set_speaker" && cmd.speaker === false), "speaker toggle dispatches set_speaker(false)")

  // 6. Pressing Talk a second time tears down the conversation, stops mic uplink, and sends VoiceConversation.end.
  await act(async () => { talkBtn.click() })
  await settle(40)
  assert.equal(audio.isCapturing(), false, "mic uplink stopped on end")
  assert.ok(shell.kernel.voiceConversations.some(cmd => cmd.op === "end" && cmd.conversation_id === "voice-1"), "second Talk press sends VoiceConversation.end")
  assert.equal(talkBtn.getAttribute("aria-pressed"), "false")
  assert.equal(talkBtn.dataset.voiceState, undefined)

  // 7. Re-focus the Room, start again, and when the line drops after reconnect gives up, show the actionable message.
  await shell.openRoom()
  await settle(40)
  await act(async () => { talkBtn.click() })
  await settle(40)
  const secondId = shell.kernel.voiceConversations.filter(cmd => cmd.op === "start").length
  await act(async () => {
    shell.kernel.emitVoiceConversation(`voice-${secondId}`, { kind: "ended", reason: "Live voice connection was interrupted." })
  })
  await settle(40)
  assert.equal(talkBtn.getAttribute("aria-pressed"), "false")
  assert.equal(talkBtn.dataset.voiceState, undefined)
  assert.match(
    shell.doc.querySelector("[data-dictation-problem]")?.textContent ?? "",
    /The talk ended because the line dropped\. Press Talk to go on\./,
  )
})

test("Row 1248 (phone compact): Talk entry works in phone layout and surfaces kernel refusal in the one-line prompt banner", async t => {
  const audio = fakeAudioDriver()
  const shell = await mount(t, { compact: true, voiceAudioDriver: audio.driver })
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()
  await settle(60)

  const talkBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-voice-conversation']")
  assert.ok(talkBtn, "phone prompt bar renders Talk button")

  // Simulate kernel refusing start -> plain-language single-line banner above prompt, no pill.
  const origSend = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async <T,>(req: Parameters<typeof origSend>[0]): Promise<T> => {
    if ("VoiceConversation" in req) throw new Error("Voice conversation unavailable right now.")
    return origSend<T>(req)
  }
  await act(async () => { talkBtn.click() })
  await settle(60)
  assert.equal(shell.doc.querySelector("[data-voice-conversation-pill]"), null)
  assert.match(shell.doc.querySelector("[data-dictation-problem]")?.textContent ?? "", /Voice conversation unavailable right now\./)
})

test("Row 1248: step-by-step engine attribute, mic permission error in prompt banner, and in-flight start cancelled by dictation ends cleanly", async t => {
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
  })
  await settle(60)

  assert.equal(shell.doc.querySelector("[data-voice-conversation-pill]"), null, "no floating pill")
  assert.equal(talkBtn.dataset.voiceEngine, "step_by_step")
  assert.match(shell.doc.querySelector("[data-dictation-problem]")?.textContent ?? "", /Microphone permission denied\./)

  // End the first session, then verify an in-flight start cancelled by starting dictation sends VoiceConversation.end
  // as soon as the kernel's start reply arrives instead of leaking a live voice session.
  await act(async () => { talkBtn.click() })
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
  assert.equal(talkBtn.dataset.voiceState, "connecting", "Talk icon shows connecting state while start is in flight")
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
  assert.equal(talkBtn.dataset.voiceState, undefined, "cancelled in-flight start returns Talk icon to idle")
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
  assert.equal(talkBtn.dataset.voiceState, "listening", "Talk icon is active")
  assert.equal(muteBtn.getAttribute("aria-pressed"), "false", "speaker button keeps the person's unmuted choice during Talk")
  assert.ok(playerStops >= 1, "read-aloud playback stopped when Talk started")

  // 3. End Talk -> read-aloud automatically resumes with a fresh feed (voice-3) and plays the next reply aloud.
  await act(async () => { talkBtn.click() })
  await settle(60)
  assert.equal(talkBtn.dataset.voiceState, undefined, "Talk ended")
  const readAlouds = shell.kernel.voiceConversations.filter(c => c.op === "read_aloud")
  assert.equal(readAlouds.length, 2, "ending Talk automatically opens a fresh read_aloud feed for the focused agent")

  await act(async () => {
    shell.kernel.emitVoiceConversation("voice-3", { kind: "audio", seq: 1, sample_rate_hz: 24_000, pcm_base64: btoa("\x01\x00\x02\x00") })
  })
  await settle(40)
  assert.equal(playedReadAloud.length, 1, "subsequent reply after Talk ends plays aloud without toggling mute")
})

test("Row 1248 / tracker #1465: one speaker state governs Talk and typed read-aloud with no second switch", async t => {
  const audio = fakeAudioDriver()
  const playedReadAloud: number[] = []
  const voicePlayer = {
    async play(pcm: Uint8Array) { playedReadAloud.push(pcm.byteLength) },
    stop() {},
    unlock() {},
    async close() {},
  }
  const shell = await mount(t, { voiceAudioDriver: audio.driver, voicePlayer })
  shell.kernel.voice.configured = true
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()
  await settle(60)

  const muteBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-mute']")!
  const talkBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-voice-conversation']")!
  assert.equal(muteBtn.getAttribute("aria-pressed"), "true", "speaker starts muted")

  // Start Talk (voice question) -> turns the single speaker button ON.
  await act(async () => { talkBtn.click() })
  await settle(60)
  assert.equal(talkBtn.dataset.voiceState, "listening", "Talk is active")
  assert.equal(muteBtn.getAttribute("aria-pressed"), "false", "starting Talk turns the single speaker button ON")

  // Play one live audio frame.
  await act(async () => {
    shell.kernel.emitVoiceConversation("voice-1", { kind: "audio", seq: 1, sample_rate_hz: 24_000, pcm_base64: btoa("\x01\x00\x02\x00") })
  })
  assert.equal(audio.played.length, 1, "live audio plays while speaker is ON")

  // One tap on the speaker button silences live Talk immediately and sets the single state OFF.
  await act(async () => { muteBtn.click() })
  await settle(40)
  assert.ok(
    shell.kernel.voiceConversations.some(c => c.op === "set_speaker" && c.speaker === false),
    "speaker button sends set_speaker(false) for active Talk",
  )
  assert.equal(muteBtn.getAttribute("aria-pressed"), "true", "speaker shows OFF at once")
  assert.ok(audio.downlinkStops >= 1, "live downlink stops immediately on mute")
  assert.equal(talkBtn.dataset.voiceState, "listening", "Talk stays active while output is muted")

  // Incoming audio while muted is dropped.
  await act(async () => {
    shell.kernel.emitVoiceConversation("voice-1", { kind: "audio", seq: 2, sample_rate_hz: 24_000, pcm_base64: btoa("\x01\x00\x02\x00") })
  })
  assert.equal(audio.played.length, 1, "audio dropped while speaker is OFF")

  // Ending Talk while speaker is OFF keeps the single speaker button OFF (typed questions stay silent).
  await act(async () => { talkBtn.click() })
  await settle(60)
  assert.equal(muteBtn.getAttribute("aria-pressed"), "true", "speaker remains OFF after Talk ends")
  assert.equal(shell.kernel.voiceConversations.filter(c => c.op === "read_aloud").length, 0, "no read_aloud started while speaker is OFF")

  // Starting Talk again turns the single speaker button back ON; ending Talk while ON keeps speaker ON so typed questions follow it.
  await act(async () => { talkBtn.click() })
  await settle(60)
  assert.equal(muteBtn.getAttribute("aria-pressed"), "false", "new voice Talk turns single speaker button ON")
  await act(async () => { talkBtn.click() })
  await settle(60)
  assert.equal(muteBtn.getAttribute("aria-pressed"), "false", "speaker stays ON after Talk ends (single state, no second switch)")
  assert.equal(shell.kernel.voiceConversations.filter(c => c.op === "read_aloud").length, 1, "read_aloud opens so subsequent typed replies follow the ON speaker button")
})

test("tracker #1465: remounting PromptSound after tapping speaker off keeps speaker off instead of re-applying old voice question", async t => {
  const { default: PromptSound } = await import("./prompt-sound.js")
  const { createElement, useState } = await import("react")
  const { createRoot } = await import("react-dom/client")
  const shell = await mount(t)
  await act(async () => { shell.kernel.setStatus(connected) })
  const values = new Map<string, unknown>()
  const storage: import("@chariox/terminal-domain").ClientStorage = {
    read: key => values.get(key.name) as never,
    write: (key, value) => { values.set(key.name, value); return { saved: true } },
  }
  const host = shell.doc.createElement("div")
  shell.doc.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  let triggerVoiceQuestion!: () => void
  let setMounted!: (shown: boolean) => void
  function Harness() {
    const [voiceQuestionNonce, setNonce] = useState(0)
    const [shown, setShown] = useState(true)
    triggerVoiceQuestion = () => setNonce(n => n + 1)
    setMounted = setShown
    return shown
      ? createElement(PromptSound, {
          navigator: shell.navigator,
          storage,
          principal: "owner",
          focusedAgent: null,
          kernelId: null,
          openVoiceSettings: () => {},
          notify: () => {},
          voiceQuestionNonce,
          onVoiceQuestionHandled: (nonce: number) => setNonce(cur => (cur === nonce ? 0 : cur)),
        })
      : null
  }

  await act(async () => { root.render(createElement(Harness)) })
  const btn = () => host.querySelector<HTMLButtonElement>("[data-action='toggle-mute']")!
  assert.equal(btn().getAttribute("aria-pressed"), "true", "starts OFF")

  // Voice question turns speaker ON and clears the pending trigger.
  await act(async () => { triggerVoiceQuestion() })
  await settle(20)
  assert.equal(btn().getAttribute("aria-pressed"), "false", "voice question turns speaker ON")

  // Person taps speaker OFF.
  await act(async () => { btn().click() })
  await settle(20)
  assert.equal(btn().getAttribute("aria-pressed"), "true", "tap turns speaker OFF")

  // PromptSound unmounts and mounts anew -> must stay OFF.
  await act(async () => { setMounted(false) })
  await act(async () => { setMounted(true) })
  await settle(20)
  assert.equal(btn().getAttribute("aria-pressed"), "true", "remounted PromptSound stays OFF after person tapped off")
})

test("folded phone prompt during Talk shows live Talk state and End button without blocking folding, and End stops the microphone", async t => {
  const audio = fakeAudioDriver()
  const shell = await mount(t, { compact: true, voiceAudioDriver: audio.driver })
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()
  await settle(60)

  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const talkBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-voice-conversation']")!
  await act(async () => { talkBtn.click() })
  await settle(60)
  assert.equal(audio.isCapturing(), true, "mic capturing while Talk runs")
  assert.equal(talkBtn.dataset.voiceState, "listening")

  // Folding the prompt bar stays allowed while Talk is running.
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='prompt-plus']")!.click() })
  await act(async () => { shell.doc.querySelector<HTMLButtonElement>("[data-action='hide-prompt']")!.click() })
  await settle(40)
  assert.equal(bar.getAttribute("data-phone-folded"), "true", "folding is not blocked during Talk")
  assert.ok(shell.doc.querySelector("[data-action='show-prompt']"), "Show prompt remains in the folded bar")

  const foldedEnd = shell.doc.querySelector<HTMLButtonElement>("[data-action='end-voice-conversation']")
  assert.ok(foldedEnd, "folded bar renders Talk state and End button while Talk runs")
  assert.equal(foldedEnd.dataset.voiceState, "listening")
  assert.match(foldedEnd.textContent ?? "", /Listening/)
  assert.match(foldedEnd.textContent ?? "", /End/)

  // Live state updates (e.g. speaking) reflect on the folded button.
  await act(async () => {
    shell.kernel.emitVoiceConversation("voice-1", { kind: "state", state: "speaking" })
  })
  await settle(30)
  assert.equal(foldedEnd.dataset.voiceState, "speaking")
  assert.match(foldedEnd.textContent ?? "", /Speaking/)

  // Clicking End on the folded bar stops the microphone and ends Talk while staying folded.
  await act(async () => { foldedEnd.click() })
  await settle(60)
  assert.equal(audio.isCapturing(), false, "End on folded bar stops mic capture")
  assert.ok(shell.kernel.voiceConversations.some(cmd => cmd.op === "end"), "End dispatches VoiceConversation.end")
  assert.equal(shell.doc.querySelector("[data-action='end-voice-conversation']"), null, "folded Talk button disappears once Talk ends")
  assert.equal(bar.getAttribute("data-phone-folded"), "true", "prompt bar stays folded after ending Talk")
})

test("Row 2567: PromptSound never opens the microphone during read-aloud by default (even with stale v1 enabled), mute still stops, and explicit opt-in works", async t => {
  const { default: PromptSound } = await import("./prompt-sound.js")
  const { promptSoundKey, voiceBargeInKey, notifyVoiceBargeInChanged } = await import("@chariox/terminal-domain/voice")
  const { createElement } = await import("react")
  const { createRoot } = await import("react-dom/client")
  const shell = await mount(t)
  shell.kernel.voice.configured = true
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()

  const values = new Map<string, unknown>([
    [promptSoundKey("owner").name, "audible"],
    // Stale v1 "enabled" from an older build must NOT keep barge-in active.
    ["chariox.os.v1.voice-barge-in.owner", "enabled"],
  ])
  const storage: import("@chariox/terminal-domain").ClientStorage = {
    read: key => values.get(key.name) as never,
    write: (key, value) => { values.set(key.name, value); return { saved: true } },
  }

  let beginLiveCalls = 0
  let livePcmCb: ((pcm: Uint8Array) => void) | null = null
  const recorder: import("@chariox/terminal-domain").DictationRecorder = {
    async begin() { return { stop: async () => new Uint8Array(0), abort() {} } },
    async beginLive(onPcm) {
      beginLiveCalls += 1
      livePcmCb = onPcm
      return { stop: async () => {}, abort() { livePcmCb = null } }
    },
  }

  let playerStops = 0
  let playedChunks = 0
  const pendingPlays: Array<() => void> = []
  const player: import("@chariox/ui-web-platform/browser-voice-player").VoicePlayer = {
    async play() {
      playedChunks += 1
      await new Promise<void>(resolve => { pendingPlays.push(resolve) })
    },
    stop() {
      playerStops += 1
      while (pendingPlays.length > 0) pendingPlays.shift()!()
    },
    async close() {
      while (pendingPlays.length > 0) pendingPlays.shift()!()
    },
  }

  let bargeInTriggers = 0
  const speakerBridgeRef: { current: import("./use-dictation.js").VoicePlaybackBridge | null } = { current: null }
  const host = shell.doc.createElement("div")
  shell.doc.body.append(host)
  const root = createRoot(host)
  let unmounted = false
  const unmountHost = async () => {
    if (unmounted) return
    unmounted = true
    await act(async () => { root.unmount() })
    host.remove()
  }
  t.after(unmountHost)

  const focusedAgent = { kernelId: shell.kernel.kernelId, sessionId: "session-1", agentId: "agent-1" }
  await act(async () => {
    root.render(createElement(PromptSound, {
      navigator: shell.navigator,
      storage,
      principal: "owner",
      focusedAgent,
      kernelId: shell.kernel.kernelId,
      openVoiceSettings: () => {},
      notify: () => {},
      player,
      dictationRecorder: recorder,
      speakerBridgeRef,
      onBargeIn: handoff => {
        bargeInTriggers += 1
        handoff.takeLiveRecording?.(() => {})?.abort()
      },
    }))
  })
  await settle(30)

  const readAloudId = `voice-${shell.kernel.voiceConversations.filter(c => c.op === "read_aloud" || c.op === "start").length}`
  await act(async () => {
    shell.kernel.emitVoiceConversation(readAloudId, { kind: "state", state: "speaking" })
    shell.kernel.emitVoiceConversation(readAloudId, { kind: "audio", seq: 0, sample_rate_hz: 22_050, pcm_base64: "AAAAAA==" })
  })
  await settle(40)

  assert.equal(playedChunks, 1, "read-aloud audio plays")
  assert.equal(beginLiveCalls, 0, "microphone must NOT open during read-aloud when barge-in is OFF by default")
  assert.equal(speakerBridgeRef.current?.isBargeInEnabled(), false, "speaker bridge reports barge-in disabled by default")
  assert.equal(bargeInTriggers, 0)

  // Mute button stops playback immediately.
  const muteBtn = host.querySelector<HTMLButtonElement>("[data-action='toggle-mute']")!
  const stopsBeforeMute = playerStops
  await act(async () => { muteBtn.click() })
  await settle(30)
  assert.equal(muteBtn.getAttribute("aria-pressed"), "true", "mute button turns speaker OFF")
  assert.ok(playerStops > stopsBeforeMute, "mute button stops playback immediately")

  // Re-unmute and explicitly opt in via the current setting -> mic opens and sustained speech interrupts.
  await act(async () => { muteBtn.click() })
  await settle(30)
  storage.write(voiceBargeInKey("owner"), "enabled")
  await act(async () => { notifyVoiceBargeInChanged("owner", "enabled") })
  const nextReadAloudId = `voice-${shell.kernel.voiceConversations.filter(c => c.op === "read_aloud" || c.op === "start").length}`
  await act(async () => {
    shell.kernel.emitVoiceConversation(nextReadAloudId, { kind: "state", state: "speaking" })
    shell.kernel.emitVoiceConversation(nextReadAloudId, { kind: "audio", seq: 0, sample_rate_hz: 22_050, pcm_base64: "BBBBBB==" })
  })
  await settle(60)
  assert.equal(beginLiveCalls, 1, "explicitly opted-in user opens barge-in mic while speaking")
  assert.ok(livePcmCb, "live PCM callback registered after explicit opt-in")

  // Sustained loud frames trigger barge-in once opted in.
  const loud = new Uint8Array(640 * 4)
  const dv = new DataView(loud.buffer)
  for (let i = 0; i < loud.byteLength / 2; i += 1) {
    dv.setInt16(i * 2, i % 2 === 0 ? 14_000 : -14_000, true)
  }
  await act(async () => { livePcmCb!(loud) })
  await settle(30)
  assert.equal(bargeInTriggers, 1, "explicit opt-in still interrupts on sustained speech")
  await unmountHost()
})

test("Row 2521: starting full-duplex Talk clears any standing prompt banner and normal Talk closure leaves no standing banner in the way", async t => {
  const { DictationRecorderError } = await import("@chariox/terminal-domain")
  const audio = fakeAudioDriver()
  const failingDictation: import("@chariox/terminal-domain").DictationRecorder = {
    async begin() { throw new DictationRecorderError("microphoneUnavailable") },
  }
  const shell = await mount(t, { compact: true, dictation: failingDictation, voiceAudioDriver: audio.driver })
  await act(async () => { shell.kernel.setStatus(connected) })
  await shell.openRoom()
  await settle(60)

  // 1. Trigger a standing prompt banner before starting full-duplex Talk.
  const micBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-microphone']")!
  const talkBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-voice-conversation']")!
  await act(async () => { micBtn.click() })
  await settle(60)
  assert.ok(shell.doc.querySelector("[data-dictation-problem]"), "standing prompt banner appears before Talk starts")

  // 2. Starting full-duplex Talk must clear any standing banner above the Prompt bar.
  await act(async () => { talkBtn.click() })
  await settle(60)
  assert.equal(talkBtn.dataset.voiceState, "listening", "full-duplex Talk is active")
  assert.equal(
    shell.doc.querySelector("[data-dictation-problem]"),
    null,
    "no standing notice may stay above the Prompt bar while full-duplex Talk runs",
  )

  const currentVoiceId = () => `voice-${shell.kernel.voiceConversations.filter(c => c.op === "read_aloud" || c.op === "start").length}`

  // 3. Normal endings the person caused (ending Talk, locking the device) must stay silent.
  for (const normalReason of [
    "You ended the conversation.",
    "This device was locked.",
  ]) {
    if (talkBtn.dataset.voiceState === undefined) {
      await act(async () => { talkBtn.click() })
      await settle(60)
      assert.equal(talkBtn.dataset.voiceState, "listening", `Talk restarted before checking ${normalReason}`)
    }
    const id = currentVoiceId()
    await act(async () => {
      shell.kernel.emitVoiceConversation(id, { kind: "ended", reason: normalReason })
    })
    await settle(40)
    assert.equal(talkBtn.dataset.voiceState, undefined, `Talk returned to idle on ${normalReason}`)
    assert.equal(
      shell.doc.querySelector("[data-dictation-problem]"),
      null,
      `normal Talk closure (${normalReason}) must not raise a standing prompt banner`,
    )
  }

  // 4. Mid-talk dropout ("No device was listening any more.") and service faults must show once
  //    so the person knows nobody hears them, and each clears when live Talk starts again.
  for (const faultReason of [
    "No device was listening any more.",
    "The voice service closed the conversation.",
  ]) {
    await act(async () => { talkBtn.click() })
    await settle(60)
    assert.equal(talkBtn.dataset.voiceState, "listening", `Talk restarted before checking ${faultReason}`)
    const faultId = currentVoiceId()
    await act(async () => {
      shell.kernel.emitVoiceConversation(faultId, { kind: "ended", reason: faultReason })
    })
    await settle(40)
    const faultBanner = shell.doc.querySelector("[data-dictation-problem]")
    assert.ok(faultBanner, `unexpected Talk ending (${faultReason}) must show once so the person knows`)
    assert.equal(
      faultBanner.textContent?.includes(faultReason),
      true,
      `banner must carry the ending reason (${faultReason}), got: ${faultBanner.textContent}`,
    )

    await act(async () => { talkBtn.click() })
    await settle(60)
    assert.equal(talkBtn.dataset.voiceState, "listening")
    assert.equal(
      shell.doc.querySelector("[data-dictation-problem]"),
      null,
      `starting live Talk again must clear the previous banner (${faultReason})`,
    )
    const cleanId = currentVoiceId()
    await act(async () => {
      shell.kernel.emitVoiceConversation(cleanId, { kind: "ended", reason: "You ended the conversation." })
    })
    await settle(40)
  }
})

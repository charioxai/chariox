// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1347: remote browser tab Opus audio playback on the kernel's `browser_audio` resource feed.
// Deduplicates to at most one feed watch and one WebCodecs/WebAudio player per kernel across all mounted Browser views.
// Same-machine viewers receive `local_audio` and allocate no WebAudio/WebCodecs resources.
import type { FeedParams, FeedWatcher, KernelId } from "@chariox/terminal-domain"
import type { KernelBrowserController } from "./controller.js"

export const BROWSER_AUDIO_RESOURCE = "browser_audio"

const JITTER_LEAD_SECS = 0.04
const MAX_PLAYOUT_DRIFT_SECS = 0.25
const DEFAULT_SAMPLE_RATE_HZ = 48_000
const DEFAULT_CHANNELS = 2
const DEFAULT_FRAME_DURATION_US = 20_000
const ENDED_RETRY_BASE_MS = 500
const ENDED_RETRY_MAX_ATTEMPTS = 3
const NON_RETRYABLE_END_REASONS = new Set(["tab_closed", "browser_stopped", "unsubscribed"])

const unlockCallbacks = new Set<() => void>()

/** Synchronously resume any suspended remote-browser AudioContext inside a trusted gesture from a mirrored iframe. */
export function unlockRemoteBrowserAudio(): void {
  for (const resume of [...unlockCallbacks]) resume()
}

export type BrowserAudioFeedEvent =
  | { readonly kind: "local_audio"; readonly tab_id: string; readonly generation: number }
  | {
      readonly kind: "ready"
      readonly tab_id: string
      readonly generation: number
      readonly subscription_id: string
      readonly codec: string
      readonly sample_rate_hz: number
      readonly channels: number
      readonly frame_duration_us: number
    }
  | {
      readonly kind: "frame"
      readonly seq: number
      readonly timestamp_us: number
      readonly duration_us: number
      readonly codec: string
      readonly sample_rate_hz: number
      readonly channels: number
      readonly data_base64: string
    }
  | { readonly kind: "ended"; readonly reason: string }

export interface RemoteBrowserAudioConfig {
  readonly codec: string
  readonly sampleRateHz: number
  readonly channels: number
}

export interface RemoteBrowserAudioFrame extends RemoteBrowserAudioConfig {
  readonly data: Uint8Array
  readonly timestampUs: number
  readonly durationUs: number
}

/** Injectable Opus decoder + WebAudio playout adapter so Node unit tests exercise the exact lifecycle. */
export interface RemoteBrowserAudioPlayer {
  configure(config: RemoteBrowserAudioConfig): void
  playFrame(frame: RemoteBrowserAudioFrame): void
  stop(): void
}

function positiveInt(value: unknown, fallback: number): number {
  return typeof value === "number" && Number.isSafeInteger(value) && value > 0 ? value : fallback
}

function nonNegativeInt(value: unknown, fallback: number): number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : fallback
}

export function parseBrowserAudioFeedEvent(data: unknown): BrowserAudioFeedEvent | null {
  if (!data || typeof data !== "object") return null
  const record = data as Record<string, unknown>
  if (record.kind === "local_audio") {
    if (typeof record.tab_id !== "string" || !record.tab_id || typeof record.generation !== "number") return null
    return { kind: "local_audio", tab_id: record.tab_id, generation: record.generation }
  }
  if (record.kind === "ready") {
    if (typeof record.tab_id !== "string" || !record.tab_id || typeof record.generation !== "number") return null
    if (typeof record.subscription_id !== "string" || !record.subscription_id) return null
    const channels = positiveInt(record.channels, DEFAULT_CHANNELS)
    return {
      kind: "ready",
      tab_id: record.tab_id,
      generation: record.generation,
      subscription_id: record.subscription_id,
      codec: typeof record.codec === "string" && record.codec ? record.codec : "opus",
      sample_rate_hz: positiveInt(record.sample_rate_hz, DEFAULT_SAMPLE_RATE_HZ),
      channels: channels <= 2 ? channels : DEFAULT_CHANNELS,
      frame_duration_us: positiveInt(record.frame_duration_us, DEFAULT_FRAME_DURATION_US),
    }
  }
  if (record.kind === "frame") {
    if (typeof record.data_base64 !== "string" || !record.data_base64) return null
    const channels = positiveInt(record.channels, DEFAULT_CHANNELS)
    return {
      kind: "frame",
      seq: nonNegativeInt(record.seq, 0),
      timestamp_us: nonNegativeInt(record.timestamp_us, 0),
      duration_us: positiveInt(record.duration_us, DEFAULT_FRAME_DURATION_US),
      codec: typeof record.codec === "string" && record.codec ? record.codec : "opus",
      sample_rate_hz: positiveInt(record.sample_rate_hz, DEFAULT_SAMPLE_RATE_HZ),
      channels: channels <= 2 ? channels : DEFAULT_CHANNELS,
      data_base64: record.data_base64,
    }
  }
  if (record.kind === "ended") {
    return { kind: "ended", reason: typeof record.reason === "string" && record.reason ? record.reason : "ended" }
  }
  return null
}

export function decodeAudioBase64(encoded: string): Uint8Array {
  if (typeof atob === "function") {
    const binary = atob(encoded)
    const out = new Uint8Array(binary.length)
    for (let i = 0; i < binary.length; i++) out[i] = binary.charCodeAt(i)
    return out
  }
  return Uint8Array.from(Buffer.from(encoded, "base64"))
}

type WebCodecsGlobals = {
  AudioContext?: typeof AudioContext
  webkitAudioContext?: typeof AudioContext
  AudioDecoder?: typeof AudioDecoder
  EncodedAudioChunk?: typeof EncodedAudioChunk
}

function scheduleAudioData(ctx: AudioContext, data: AudioData, nextStartRef: { value: number }): void {
  const frames = data.numberOfFrames
  const srcChannels = Math.max(1, data.numberOfChannels || 1)
  const channels = Math.min(2, srcChannels)
  const sampleRate = data.sampleRate || ctx.sampleRate || DEFAULT_SAMPLE_RATE_HZ
  if (frames <= 0) return
  const buffer = ctx.createBuffer(channels, frames, sampleRate)
  if (data.format === "f32-planar") {
    for (let ch = 0; ch < channels; ch++) {
      const plane = new Float32Array(frames)
      data.copyTo(plane, { planeIndex: ch, format: "f32-planar" })
      buffer.copyToChannel(plane, ch)
    }
  } else {
    try {
      for (let ch = 0; ch < channels; ch++) {
        const plane = new Float32Array(frames)
        data.copyTo(plane, { planeIndex: ch, format: "f32-planar" })
        buffer.copyToChannel(plane, ch)
      }
    } catch {
      const interleaved = new Float32Array(frames * srcChannels)
      data.copyTo(interleaved, { planeIndex: 0, format: "f32" })
      for (let ch = 0; ch < channels; ch++) {
        const plane = new Float32Array(frames)
        for (let i = 0; i < frames; i++) plane[i] = interleaved[i * srcChannels + ch]!
        buffer.copyToChannel(plane, ch)
      }
    }
  }
  const source = ctx.createBufferSource()
  source.buffer = buffer
  source.connect(ctx.destination)
  const now = ctx.currentTime
  if (nextStartRef.value <= now || nextStartRef.value - now > MAX_PLAYOUT_DRIFT_SECS) {
    nextStartRef.value = now + JITTER_LEAD_SECS
  }
  source.start(nextStartRef.value)
  nextStartRef.value += buffer.duration
}

export function createWebCodecsOpusAudioPlayer(): RemoteBrowserAudioPlayer {
  const globals = globalThis as unknown as WebCodecsGlobals
  const AudioCtx = globals.AudioContext ?? globals.webkitAudioContext
  const DecoderCtor = globals.AudioDecoder
  const ChunkCtor = globals.EncodedAudioChunk
  if (!AudioCtx || !DecoderCtor || !ChunkCtor) {
    return { configure() {}, playFrame() {}, stop() {} }
  }

  let ctx: AudioContext | null = null
  let decoder: AudioDecoder | null = null
  let configuredKey = ""
  let closed = false
  let unlockAttached = false
  const nextStartRef = { value: -1 }

  const detachUnlock = () => {
    unlockCallbacks.delete(tryResume)
    if (!unlockAttached || typeof window === "undefined") return
    unlockAttached = false
    window.removeEventListener("pointerdown", tryResume, true)
    window.removeEventListener("keydown", tryResume, true)
  }

  const attachUnlock = () => {
    if (closed) return
    unlockCallbacks.add(tryResume)
    if (unlockAttached || typeof window === "undefined") return
    unlockAttached = true
    window.addEventListener("pointerdown", tryResume, { capture: true, passive: true })
    window.addEventListener("keydown", tryResume, { capture: true, passive: true })
  }

  const resumeContext = (activeCtx: AudioContext) => {
    if (closed || ctx !== activeCtx) { detachUnlock(); return }
    if (activeCtx.state === "running") { detachUnlock(); return }
    attachUnlock()
    void activeCtx.resume().then(() => {
      if (!closed && ctx === activeCtx && activeCtx.state === "running") detachUnlock()
    }).catch(() => {})
  }

  const tryResume = () => {
    if (closed || !ctx) { detachUnlock(); return }
    resumeContext(ctx)
  }

  const releaseContext = () => {
    detachUnlock()
    nextStartRef.value = -1
    if (ctx) {
      const closing = ctx
      ctx = null
      void closing.close().catch(() => {})
    }
  }

  const ensureContext = (sampleRateHz: number): AudioContext | null => {
    if (closed) return null
    if (!ctx) {
      try {
        ctx = new AudioCtx({ sampleRate: sampleRateHz })
      } catch {
        // Some audio outputs reject explicit sampleRate options; createBuffer resamples to ctx.sampleRate.
        try {
          ctx = new AudioCtx()
        } catch {
          return null
        }
      }
    }
    if (ctx.state !== "running") resumeContext(ctx)
    else detachUnlock()
    return ctx
  }

  const configure = (config: RemoteBrowserAudioConfig) => {
    if (closed) return
    const key = `${config.codec}:${config.sampleRateHz}:${config.channels}`
    if (decoder && decoder.state === "configured" && configuredKey === key) return
    if (decoder) {
      try { if (decoder.state !== "closed") decoder.close() } catch { /* already closed */ }
      decoder = null
    }
    configuredKey = key
    const activeCtx = ensureContext(config.sampleRateHz)
    if (!activeCtx) {
      configuredKey = ""
      return
    }
    let nextDecoder: AudioDecoder | null = null
    try {
      nextDecoder = new DecoderCtor({
        output: audioData => {
          try {
            if (closed || !ctx || decoder !== nextDecoder) return
            if (ctx.state !== "running") {
              resumeContext(ctx)
              return
            }
            detachUnlock()
            scheduleAudioData(ctx, audioData, nextStartRef)
          } finally {
            audioData.close()
          }
        },
        error: () => {
          if (nextDecoder) {
            try { if (nextDecoder.state !== "closed") nextDecoder.close() } catch { /* already closed */ }
          }
          if (decoder === nextDecoder || decoder === null) {
            decoder = null
            configuredKey = ""
            releaseContext()
          }
        },
      })
      nextDecoder.configure({
        codec: config.codec,
        sampleRate: config.sampleRateHz,
        numberOfChannels: config.channels,
      })
      decoder = nextDecoder
    } catch {
      configuredKey = ""
      decoder = null
      if (nextDecoder) {
        try { if (nextDecoder.state !== "closed") nextDecoder.close() } catch { /* already closed */ }
      }
      releaseContext()
    }
  }

  return {
    configure,
    playFrame(frame) {
      if (closed || frame.data.byteLength === 0) return
      configure(frame)
      if (!decoder || decoder.state !== "configured") return
      try {
        decoder.decode(new ChunkCtor({
          type: "key",
          timestamp: frame.timestampUs,
          duration: frame.durationUs,
          data: frame.data,
        }))
      } catch {
        // Ignore malformed or undecodable Opus frame without tearing down the session.
      }
    },
    stop() {
      if (closed) return
      closed = true
      configuredKey = ""
      if (decoder) {
        try { if (decoder.state !== "closed") decoder.close() } catch { /* already closed */ }
        decoder = null
      }
      releaseContext()
    },
  }
}

export type BrowserAudioWatchFn = (
  kernelId: KernelId,
  feed: string,
  params: FeedParams,
  watcher: FeedWatcher,
) => () => void

export type RemoteBrowserAudioControllerLike = Pick<KernelBrowserController, "current" | "tabs" | "subscribe">

type DesiredTarget = { readonly key: string; readonly tabId: string; readonly generation: number }

type KernelAudioParticipant = {
  readonly watchKernelFeed: BrowserAudioWatchFn
  readonly controller: RemoteBrowserAudioControllerLike
  readonly createPlayer: () => RemoteBrowserAudioPlayer
  focused: boolean
  order: number
}

type ActiveKernelAudioSession = {
  readonly key: string
  readonly tabId: string
  readonly generation: number
  stopFeed: () => void
  player: RemoteBrowserAudioPlayer | null
  localOnly: boolean
}

type KernelAudioCoordinator = {
  readonly participants: Set<KernelAudioParticipant>
  active: ActiveKernelAudioSession | null
  retryTimer: ReturnType<typeof setTimeout> | null
  retryKey: string | null
  retryCount: number
  retryExhausted: boolean
}

let participantOrder = 0
const kernelAudioCoordinators = new Map<KernelId, KernelAudioCoordinator>()

function desiredTargetOf(controller: RemoteBrowserAudioControllerLike): DesiredTarget | null {
  const view = controller.current
  if (!view) return null
  const tabId = view.tab.tab_id
  const generation = view.generation
  if (!tabId || !Number.isSafeInteger(generation) || generation < 1) return null
  const latestTab = controller.tabs.find(tab => tab.tab_id === tabId)
  const muted = typeof latestTab?.muted === "boolean" ? latestTab.muted : Boolean(view.tab.muted)
  if (muted) return null
  // Only subscribe remote tab audio when Chromium reports the tab is audible (when boolean `audible`
  // is reported); silent tabs must not keep tabCapture / offscreen audio capture spinning in Chromium.
  const audible = typeof latestTab?.audible === "boolean"
    ? latestTab.audible
    : typeof view.tab.audible === "boolean"
      ? view.tab.audible
      : null
  if (audible === false) return null
  return { key: `${tabId}\0${generation}`, tabId, generation }
}

function clearRetry(coordinator: KernelAudioCoordinator, resetCount = false): void {
  if (coordinator.retryTimer !== null) {
    clearTimeout(coordinator.retryTimer)
    coordinator.retryTimer = null
  }
  if (resetCount) {
    coordinator.retryKey = null
    coordinator.retryCount = 0
    coordinator.retryExhausted = false
  }
}

function stopKernelSession(coordinator: KernelAudioCoordinator): void {
  if (!coordinator.active) return
  const prev = coordinator.active
  coordinator.active = null
  prev.player?.stop()
  prev.player = null
  prev.stopFeed()
}

function reconcileKernelAudio(kernelId: KernelId): void {
  const coordinator = kernelAudioCoordinators.get(kernelId)
  if (!coordinator) return

  let winner: { readonly participant: KernelAudioParticipant; readonly target: DesiredTarget } | null = null
  for (const participant of coordinator.participants) {
    const target = desiredTargetOf(participant.controller)
    if (!target) continue
    if (
      !winner
      || (participant.focused && !winner.participant.focused)
      || (participant.focused === winner.participant.focused && participant.order > winner.participant.order)
    ) {
      winner = { participant, target }
    }
  }

  if (!winner) {
    clearRetry(coordinator, true)
    stopKernelSession(coordinator)
    if (coordinator.participants.size === 0) {
      kernelAudioCoordinators.delete(kernelId)
    }
    return
  }

  if (coordinator.retryKey && coordinator.retryKey !== winner.target.key) {
    clearRetry(coordinator, true)
  }

  if (coordinator.active && coordinator.active.key === winner.target.key) {
    return
  }

  if (
    !coordinator.active
    && coordinator.retryKey === winner.target.key
    && (coordinator.retryTimer !== null || coordinator.retryExhausted)
  ) {
    return
  }

  stopKernelSession(coordinator)

  const session: ActiveKernelAudioSession = {
    key: winner.target.key,
    tabId: winner.target.tabId,
    generation: winner.target.generation,
    stopFeed: () => {},
    player: null,
    localOnly: false,
  }
  coordinator.active = session
  const createPlayer = winner.participant.createPlayer

  let stopFeed: () => void
  try {
    stopFeed = winner.participant.watchKernelFeed(
      kernelId,
      BROWSER_AUDIO_RESOURCE,
      { tab_id: winner.target.tabId, generation: winner.target.generation },
      {
        snapshot(data) {
          if (coordinator.active !== session) return
          const event = parseBrowserAudioFeedEvent(data)
          if (!event) return
          if (event.kind === "local_audio") {
            session.localOnly = true
            session.player?.stop()
            session.player = null
            return
          }
          if (session.localOnly) return
          if (event.kind === "ready") {
            session.player ??= createPlayer()
            session.player.configure({
              codec: event.codec,
              sampleRateHz: event.sample_rate_hz,
              channels: event.channels,
            })
            return
          }
          if (event.kind === "frame") {
            let bytes: Uint8Array
            try {
              bytes = decodeAudioBase64(event.data_base64)
            } catch {
              return
            }
            if (bytes.byteLength === 0) return
            if (coordinator.retryKey === session.key) {
              clearRetry(coordinator, true)
            }
            session.player ??= createPlayer()
            session.player.playFrame({
              data: bytes,
              timestampUs: event.timestamp_us,
              durationUs: event.duration_us,
              codec: event.codec,
              sampleRateHz: event.sample_rate_hz,
              channels: event.channels,
            })
            return
          }
          if (event.kind === "ended") {
            const key = session.key
            stopKernelSession(coordinator)
            if (NON_RETRYABLE_END_REASONS.has(event.reason) || coordinator.participants.size === 0) {
              clearRetry(coordinator, false)
              coordinator.retryKey = key
              coordinator.retryExhausted = true
              return
            }
            const attempts = coordinator.retryKey === key ? coordinator.retryCount : 0
            clearRetry(coordinator, false)
            coordinator.retryKey = key
            if (attempts < ENDED_RETRY_MAX_ATTEMPTS) {
              coordinator.retryCount = attempts + 1
              coordinator.retryExhausted = false
              const delayMs = ENDED_RETRY_BASE_MS * (2 ** attempts)
              coordinator.retryTimer = setTimeout(() => {
                coordinator.retryTimer = null
                reconcileKernelAudio(kernelId)
              }, delayMs)
            } else {
              coordinator.retryExhausted = true
            }
          }
        },
        refused() {
          if (coordinator.active === session) stopKernelSession(coordinator)
        },
      },
    )
  } catch (error) {
    if (coordinator.active === session) stopKernelSession(coordinator)
    throw error
  }
  // A synchronous `ended` or refusal inside watchKernelFeed already retired `session`: release its watch handle now.
  if (coordinator.active !== session) {
    stopFeed()
    return
  }
  session.stopFeed = stopFeed
}

export interface RemoteBrowserAudioAttachment {
  stop(): void
  setFocused(focused: boolean): void
}

export function attachRemoteBrowserAudio(options: {
  readonly watchKernelFeed: BrowserAudioWatchFn
  readonly kernelId: KernelId
  readonly controller: RemoteBrowserAudioControllerLike
  readonly focused?: boolean
  readonly createPlayer?: () => RemoteBrowserAudioPlayer
}): RemoteBrowserAudioAttachment {
  let coordinator = kernelAudioCoordinators.get(options.kernelId)
  if (!coordinator) {
    coordinator = { participants: new Set(), active: null, retryTimer: null, retryKey: null, retryCount: 0, retryExhausted: false }
    kernelAudioCoordinators.set(options.kernelId, coordinator)
  }

  const participant: KernelAudioParticipant = {
    watchKernelFeed: options.watchKernelFeed,
    controller: options.controller,
    createPlayer: options.createPlayer ?? createWebCodecsOpusAudioPlayer,
    focused: Boolean(options.focused),
    order: ++participantOrder,
  }
  coordinator.participants.add(participant)

  let disposed = false
  const onControllerChange = () => {
    if (disposed) return
    reconcileKernelAudio(options.kernelId)
  }
  const unsubscribe = options.controller.subscribe(onControllerChange)
  reconcileKernelAudio(options.kernelId)

  return {
    setFocused(nextFocused: boolean) {
      if (disposed || participant.focused === nextFocused) return
      participant.focused = nextFocused
      if (nextFocused) participant.order = ++participantOrder
      reconcileKernelAudio(options.kernelId)
    },
    stop() {
      if (disposed) return
      disposed = true
      unsubscribe()
      coordinator.participants.delete(participant)
      reconcileKernelAudio(options.kernelId)
    },
  }
}

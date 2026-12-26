// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Browser PCM voice player (P1 Speak): plays mono signed 16-bit little-endian PCM chunks
// through Web Audio (AudioContext + AudioBufferSourceNode) with instant stop() for mute and barge-in.

export interface VoicePlayer {
  /** Synchronously creates/resumes AudioContext inside a user gesture (e.g. clicking Unmute). */
  unlock?(): void
  /** Plays mono signed 16-bit LE PCM at `sampleRateHz`. Resolves when playback ends or is stopped. */
  play(pcm: Uint8Array, sampleRateHz: number): Promise<void>
  /** Immediately halts all playing and scheduled audio (< 20 ms). */
  stop(): void
  /** Releases the underlying audio resources. */
  close(): Promise<void>
}

export interface VoiceAudioBuffer {
  readonly duration: number
  getChannelData(channel: number): Float32Array
}

export interface VoiceAudioBufferSourceNode {
  buffer: VoiceAudioBuffer | null
  onended: (() => void) | null
  connect(destination: unknown): void
  disconnect(): void
  start(when?: number): void
  stop(when?: number): void
}

export interface VoiceAudioContext {
  readonly currentTime: number
  readonly destination: unknown
  readonly state: string
  resume(): Promise<void>
  suspend?(): Promise<void>
  close(): Promise<void>
  createBuffer(numberOfChannels: number, length: number, sampleRate: number): VoiceAudioBuffer
  createBufferSource(): VoiceAudioBufferSourceNode
}

export interface VoicePlayerEnvironment {
  readonly AudioContext?: new () => VoiceAudioContext
  /** Optional injected player for tests or headless Chrome live capture cells. */
  readonly override?: VoicePlayer
}

/** Converts mono signed 16-bit little-endian PCM bytes into normalized float32 samples [-1, 1). */
export function pcm16LeToFloat32(pcm: Uint8Array): Float32Array {
  const sampleCount = Math.floor(pcm.byteLength / 2)
  const samples = new Float32Array(sampleCount)
  const view = new DataView(pcm.buffer, pcm.byteOffset, sampleCount * 2)
  for (let index = 0; index < sampleCount; index++) {
    samples[index] = view.getInt16(index * 2, true) / 32768
  }
  return samples
}

function currentEnvironment(): VoicePlayerEnvironment {
  const view = globalThis as unknown as {
    AudioContext?: new () => VoiceAudioContext
    webkitAudioContext?: new () => VoiceAudioContext
    __charioxVoicePlayer?: VoicePlayer
  }
  return {
    AudioContext: view.AudioContext ?? view.webkitAudioContext,
    override: view.__charioxVoicePlayer,
  }
}

/** Creates a Web Audio PCM voice player, or undefined when the environment cannot play audio. */
export function browserVoicePlayer(env: VoicePlayerEnvironment = currentEnvironment()): VoicePlayer | undefined {
  if (env.override) return env.override
  const AudioContextCtor = env.AudioContext
  if (!AudioContextCtor) return undefined

  let context: VoiceAudioContext | null = null
  let nextStartTime = 0
  let generation = 0
  let desiredSuspended = false
  let suspendPromise: Promise<void> | null = null
  const activeSources = new Set<VoiceAudioBufferSourceNode>()
  const pendingResolvers = new Set<() => void>()

  const ensureContext = (): VoiceAudioContext => {
    if (!context || context.state === "closed") {
      context = new AudioContextCtor()
      nextStartTime = 0
      desiredSuspended = false
      suspendPromise = null
    }
    return context
  }

  const stop = (): void => {
    generation++
    nextStartTime = 0
    for (const source of activeSources) {
      source.onended = null
      try { source.stop(0) } catch { /* Already stopped. */ }
      try { source.disconnect() } catch { /* Already disconnected. */ }
    }
    activeSources.clear()
    for (const resolve of pendingResolvers) resolve()
    pendingResolvers.clear()
    // Suspend the running AudioContext immediately so OS/PipeWire sink-inputs cork right away (< 0.2 s silence).
    if (context && context.state === "running" && typeof context.suspend === "function") {
      desiredSuspended = true
      const promise = Promise.resolve(context.suspend()).catch(() => {}).finally(() => {
        if (suspendPromise === promise) suspendPromise = null
      })
      suspendPromise = promise
    }
  }

  return {
    unlock(): void {
      const audio = ensureContext()
      desiredSuspended = false
      if (suspendPromise) {
        const wait = suspendPromise
        void wait.then(() => {
          if (!desiredSuspended && context === audio && audio.state !== "closed") {
            void audio.resume().catch(() => {})
          }
        })
      } else if (audio.state === "suspended") {
        void audio.resume().catch(() => {})
      }
    },
    async play(pcm: Uint8Array, sampleRateHz: number): Promise<void> {
      if (!Number.isFinite(sampleRateHz) || sampleRateHz <= 0) return
      const samples = pcm16LeToFloat32(pcm)
      if (samples.length === 0) return
      const runGeneration = generation
      const audio = ensureContext()
      desiredSuspended = false
      if (suspendPromise) {
        await suspendPromise
        if (runGeneration !== generation) return
      }
      if (audio.state === "suspended") {
        await audio.resume()
        if (runGeneration !== generation) return
      }
      if (audio.state === "closed") return
      const buffer = audio.createBuffer(1, samples.length, sampleRateHz)
      buffer.getChannelData(0).set(samples)
      const source = audio.createBufferSource()
      source.buffer = buffer
      source.connect(audio.destination)
      const previousNextStartTime = nextStartTime
      const startAt = Math.max(audio.currentTime, nextStartTime)
      const scheduledEnd = startAt + buffer.duration
      nextStartTime = scheduledEnd
      activeSources.add(source)
      await new Promise<void>((resolve, reject) => {
        let finished = false
        const cleanup = () => {
          source.onended = null
          activeSources.delete(source)
          pendingResolvers.delete(finish)
          try { source.disconnect() } catch { /* Already disconnected. */ }
        }
        const finish = () => {
          if (finished) return
          finished = true
          cleanup()
          resolve()
        }
        pendingResolvers.add(finish)
        source.onended = finish
        try {
          source.start(startAt)
        } catch (error) {
          finished = true
          cleanup()
          if (nextStartTime === scheduledEnd) nextStartTime = previousNextStartTime
          reject(error)
        }
      })
    },
    stop,
    async close(): Promise<void> {
      stop()
      const current = context
      context = null
      if (current) await current.close().catch(() => {})
    },
  }
}

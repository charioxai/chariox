// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Bidirectional remote call audio over the relay (Row 1052):
// Subscribes to the phone kernel's `call_audio` resource feed for live 16 kHz mono PCM16LE downlink frames,
// captures the laptop/desktop microphone via WebAudio with echo cancellation / noise suppression / AGC,
// and streams 40 ms 16 kHz mono PCM16LE uplink frames via `CallCommand::PushAudio`.
// Zero polling, zero persistent audio buffers, and unconditional teardown on end, switch-to-phone, or unmount.
import { useCallback, useEffect, useRef, useState } from "react"
import { createBrowserLiveAudioDriver, type LiveAudioDriver } from "./browser-live-audio.js"
export { createBrowserLiveAudioDriver as createBrowserAudioDriver, type LiveAudioDriver as RemoteCallAudioDriver } from "./browser-live-audio.js"
import {
  MonoStreamResampler,
  REMOTE_CALL_AUDIO_FRAME_SAMPLES,
  REMOTE_CALL_AUDIO_SAMPLE_RATE,
  float32ToPcm16LeBase64,
  pcm16LeBase64ToFloat32,
} from "@chariox/terminal-domain/phone/call-audio-pcm"
import { callHangupRequest, deviceLockRefusal, type KernelId, type Navigator } from "@chariox/terminal-domain"
import {
  callAttachAudioRequest,
  callDetachAudioRequest,
  callPushAudioRequest,
  callSetAudioRouteRequest,
  readCallAudioAttachedResponse,
  remoteCallAudioFeedEventOf,
} from "@chariox/terminal-domain/phone"

export interface ActiveRemoteCallAudio {
  readonly kernelId: KernelId
  readonly callId: string
  readonly streamId: string
  readonly muted: boolean
  readonly state: "connecting" | "live" | "error"
  readonly micError: string | null
  readonly error: string | null
}

const MAX_IN_FLIGHT_UPLINK = 3
/** Cap queued cellular downlink lag without ever rewinding over playing audio. */
const REMOTE_CALL_MAX_QUEUE_SECS = 0.25
const TERMINAL_CALL_AUDIO_PUSH_CODES: ReadonlySet<string> = new Set([
  "device_locked",
  "call_audio_not_attached",
  "call_audio_stream_mismatch",
  "call_not_found",
  "call_not_active",
])

export interface RemoteCallAudioController {
  readonly active: ActiveRemoteCallAudio | null
  attach(kernelId: KernelId, callId: string, existingStreamId?: string): Promise<boolean>
  setMuted(muted: boolean): Promise<void>
  switchToPhone(): Promise<void>
  hangup(): Promise<void>
  stop(): void
}

export function useRemoteCallAudio(
  navigator: Pick<Navigator, "requestKernel" | "watchKernelFeed">,
  driver: LiveAudioDriver = createBrowserLiveAudioDriver(),
): RemoteCallAudioController {
  const [active, setActive] = useState<ActiveRemoteCallAudio | null>(null)
  const navigatorRef = useRef(navigator)
  navigatorRef.current = navigator
  const driverRef = useRef(driver)
  driverRef.current = driver
  const attachGenRef = useRef(0)
  const sessionRef = useRef<{
    kernelId: KernelId
    callId: string
    streamId: string
    muted: boolean
    nextSeq: number
    inFlight: number
    pendingSamples: Float32Array
    stopFeed: (() => void) | null
    stopDownlink: (() => void) | null
    stopUplink: (() => void) | null
    closed: boolean
  } | null>(null)

  const teardownLocal = useCallback(() => {
    attachGenRef.current += 1
    const current = sessionRef.current
    if (!current) return
    current.closed = true
    sessionRef.current = null
    current.stopUplink?.()
    current.stopDownlink?.()
    current.stopFeed?.()
    setActive(null)
  }, [])

  useEffect(() => teardownLocal, [teardownLocal])

  const attach = useCallback(async (kernelId: KernelId, callId: string, existingStreamId?: string): Promise<boolean> => {
    const existing = sessionRef.current
    if (existing && !existing.closed && existing.kernelId === kernelId && existing.callId === callId) {
      if (!existingStreamId || existing.streamId === existingStreamId) return true
    }
    teardownLocal()
    const attachGen = ++attachGenRef.current

    let streamId = existingStreamId
    let sampleRateHz = REMOTE_CALL_AUDIO_SAMPLE_RATE
    if (!streamId) {
      try {
        const reply = await navigatorRef.current.requestKernel(kernelId, callAttachAudioRequest(callId))
        if (attachGenRef.current !== attachGen) return false
        const attached = readCallAudioAttachedResponse(reply)
        streamId = attached.stream_id
        sampleRateHz = attached.sample_rate_hz
      } catch (err) {
        if (attachGenRef.current !== attachGen) return false
        const message = err instanceof Error ? err.message : String(err)
        setActive({
          kernelId,
          callId,
          streamId: "",
          muted: false,
          state: "error",
          micError: null,
          error: message,
        })
        return false
      }
    }
    if (attachGenRef.current !== attachGen) return false

    const session = {
      kernelId,
      callId,
      streamId,
      muted: false,
      nextSeq: 0,
      inFlight: 0,
      pendingSamples: new Float32Array(0),
      stopFeed: null as (() => void) | null,
      stopDownlink: null as (() => void) | null,
      stopUplink: null as (() => void) | null,
      closed: false,
    }
    sessionRef.current = session
    setActive({
      kernelId,
      callId,
      streamId,
      muted: false,
      state: "connecting",
      micError: null,
      error: null,
    })

    let downlink: ReturnType<LiveAudioDriver["startDownlink"]> | null = null
    let mediaStarted = false
    const startMedia = (rateHz: number) => {
      if (mediaStarted || session.closed || sessionRef.current !== session) return downlink
      mediaStarted = true
      downlink = driverRef.current.startDownlink(rateHz || sampleRateHz, { maxQueueSecs: REMOTE_CALL_MAX_QUEUE_SECS })
      session.stopDownlink = () => downlink?.stop()
      const uplinkResampler = new MonoStreamResampler()
      void driverRef.current.startUplink((chunk, inputRate) => {
        if (session.closed || sessionRef.current !== session || session.muted) return
        const resampled = inputRate === REMOTE_CALL_AUDIO_SAMPLE_RATE
          ? chunk
          : uplinkResampler.process(chunk, inputRate, REMOTE_CALL_AUDIO_SAMPLE_RATE)
        const combined = new Float32Array(session.pendingSamples.length + resampled.length)
        combined.set(session.pendingSamples, 0)
        combined.set(resampled, session.pendingSamples.length)

        let offset = 0
        while (offset + REMOTE_CALL_AUDIO_FRAME_SAMPLES <= combined.length) {
          const frame = combined.subarray(offset, offset + REMOTE_CALL_AUDIO_FRAME_SAMPLES)
          offset += REMOTE_CALL_AUDIO_FRAME_SAMPLES
          if (session.inFlight >= MAX_IN_FLIGHT_UPLINK) continue
          const encoded = float32ToPcm16LeBase64(frame)
          session.nextSeq += 1
          session.inFlight += 1
          void navigatorRef.current
            .requestKernel(kernelId, callPushAudioRequest(callId, streamId, session.nextSeq, REMOTE_CALL_AUDIO_SAMPLE_RATE, encoded))
            .catch((err: unknown) => {
              const { code } = deviceLockRefusal(err)
              if (code && TERMINAL_CALL_AUDIO_PUSH_CODES.has(code) && sessionRef.current === session) {
                teardownLocal()
              }
            })
            .finally(() => {
              session.inFlight = Math.max(0, session.inFlight - 1)
            })
        }
        session.pendingSamples = combined.slice(offset)
      }).then(uplink => {
        if (session.closed || sessionRef.current !== session) {
          uplink.stop()
          return
        }
        session.stopUplink = () => uplink.stop()
      }).catch((err: unknown) => {
        if (session.closed || sessionRef.current !== session) return
        const message = err instanceof Error ? err.message : "Allow microphone access to talk on this device."
        setActive(current => current && current.streamId === streamId
          ? { ...current, micError: message }
          : current)
      })
      return downlink
    }

    session.stopFeed = navigatorRef.current.watchKernelFeed(
      kernelId,
      "call_audio",
      { call_id: callId, stream_id: streamId },
      {
        snapshot(data) {
          if (session.closed || sessionRef.current !== session) return
          const event = remoteCallAudioFeedEventOf(data)
          if (!event) return
          if (event.kind === "ready") {
            if (event.call_id !== callId || event.stream_id !== streamId) return
            startMedia(event.sample_rate_hz)
            setActive(current => current && current.streamId === streamId ? { ...current, state: "live" } : current)
            return
          }
          if (event.kind === "frame") {
            const activeDownlink = startMedia(event.sample_rate_hz)
            setActive(current => current && current.streamId === streamId && current.state !== "live"
              ? { ...current, state: "live" }
              : current)
            try {
              const samples = pcm16LeBase64ToFloat32(event.pcm_base64)
              activeDownlink?.playFrame(samples, event.sample_rate_hz)
            } catch {
              // Ignore malformed downlink frame without tearing down the call.
            }
            return
          }
          if (event.kind === "ended") {
            teardownLocal()
          }
        },
        refused() {
          if (session.closed || sessionRef.current !== session) return
          teardownLocal()
        },
      },
    )

    return true
  }, [teardownLocal])

  const setMuted = useCallback(async (muted: boolean) => {
    const current = sessionRef.current
    if (!current || current.closed) return
    current.muted = muted
    setActive(state => state && state.streamId === current.streamId ? { ...state, muted } : state)
    await navigatorRef.current.requestKernel(current.kernelId, callSetAudioRouteRequest(current.callId, muted, false)).catch(() => {})
  }, [])

  const switchToPhone = useCallback(async () => {
    const current = sessionRef.current
    if (!current || current.closed) return
    const { kernelId, callId, streamId } = current
    teardownLocal()
    await navigatorRef.current.requestKernel(kernelId, callDetachAudioRequest(callId, streamId, true)).catch(() => {})
  }, [teardownLocal])

  const hangup = useCallback(async () => {
    const current = sessionRef.current
    if (!current || current.closed) return
    const { kernelId, callId } = current
    teardownLocal()
    await navigatorRef.current.requestKernel(kernelId, callHangupRequest(callId)).catch(() => {})
  }, [teardownLocal])

  return {
    active,
    attach,
    setMuted,
    switchToPhone,
    hangup,
    stop: teardownLocal,
  }
}

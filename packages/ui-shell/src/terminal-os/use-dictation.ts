// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext, useContext, useEffect, useMemo, useRef, useState, type MutableRefObject } from "react"
import type {
  DictationCapture,
  DictationFailure,
  DictationRecorder,
  KernelId,
  LiveDictationRecording,
  Navigator,
} from "@chariox/terminal-domain"
import { useScreenLocked } from "./screen-lock-context.js"

export interface DictationFinishResult {
  readonly words: string
  readonly cancelled: boolean
}

type Capture = {
  source: DictationCapture
  listening: boolean
  stopping: boolean
  words: string
  done: Promise<DictationFinishResult>
  settle: (result: DictationFinishResult) => void
}

/** `starting` waits for the first sound; `transcribing` is the time between Stop and the words. */
export type DictationPhase = "idle" | "starting" | "listening" | "transcribing"
/** Visible capture phases once the microphone has delivered sound. */
export type DictationLivePhase = "listening" | "transcribing"
export const isDictationLive = (phase: DictationPhase): phase is DictationLivePhase =>
  phase === "listening" || phase === "transcribing"

export interface VoicePlaybackBridge {
  isSpeaking(): boolean
  stopNow(): void
  isBargeInEnabled(): boolean
}

export interface BargeInHandoff {
  /** Buffered 16 kHz mono s16le PCM frames captured during speech onset. */
  readonly initialPcm?: Uint8Array
  /** Optional already-open live recording to adopt seamlessly without reopening the mic. */
  readonly takeLiveRecording?: (onPcm: (pcm: Uint8Array) => void) => LiveDictationRecording | null
}

/** Kernel running on this browser's own hardware (phone kiosk / local machine), or null for remote browsers. */
export const LocalDeviceKernelContext = createContext<KernelId | null>(null)

/** Prefer the machine the person sits at for dictation; thin web pages without a local kernel keep the connected kernel. */
export function useDictationKernel(targetKernelId: KernelId | null): KernelId | null {
  return useContext(LocalDeviceKernelContext) ?? targetKernelId
}

export interface StreamingDictationOptions {
  readonly recorder: DictationRecorder | undefined
  readonly navigator: Pick<Navigator, "dictation" | "openViewLink"> & { readonly requestKernel?: Navigator["requestKernel"] }
  readonly kernelId: KernelId | null
  /** Explicit kernel owning this browser's capture hardware; defaults to LocalDeviceKernelContext. */
  readonly captureKernelId?: KernelId | null | undefined
  readonly context?: { readonly sessionId: string; readonly agentId: string }
  readonly speakerBridgeRef?: MutableRefObject<VoicePlaybackBridge | null>
  readonly screenLocked?: boolean | undefined
  readonly maxDurationMs?: number | undefined
  readonly maxAudioBytes?: number | undefined
}

const loadRunner = () => import("./streaming-dictation-runner.js")
const fallbackNotice = "Dictation could not start."
const waveformBars = 36
const silentLevels: readonly number[] = Array.from({ length: waveformBars }, () => 0)
const abortHandoff = (handoff?: BargeInHandoff) => {
  try { handoff?.takeLiveRecording?.(() => {})?.abort() } catch { /* Handoff may already be aborted. */ }
}

export interface DictationLevelFeed {
  snapshot(): readonly number[]
  subscribe(listener: (levels: readonly number[]) => void): () => void
}

export function useDictation(
  streaming: StreamingDictationOptions,
  onWords: (words: string) => void,
  notify: (message: string | null) => void,
  target: string,
  onModelNeeded: () => void,
): {
  readonly phase: DictationPhase
  readonly partialText: string
  readonly levels: readonly number[]
  readonly levelFeed: DictationLevelFeed
  readonly micMuted: boolean
  readonly canUnmuteMic: boolean
  readonly unmuting: boolean
  readonly toggle: () => void
  readonly finish: () => Promise<DictationFinishResult>
  readonly startFromBargeIn: (handoff?: BargeInHandoff) => void
  readonly unmuteAndRetry: () => Promise<void>
  readonly cancel: () => void
} {
  const [phase, setPhase] = useState<DictationPhase>("idle")
  const [partialText, setPartialText] = useState("")
  const levelsRef = useRef<readonly number[]>(silentLevels)
  const levelListenersRef = useRef<Set<(levels: readonly number[]) => void>>(new Set())
  const publishLevels = (next: readonly number[]) => {
    levelsRef.current = next
    for (const listener of levelListenersRef.current) listener(next)
  }
  const pushLevel = (raw: number) => {
    const clamped = Number.isFinite(raw) ? Math.max(0, Math.min(1, raw)) : 0
    const value = clamped > 0.01 ? Math.round(clamped * 100) / 100 : 0
    const current = levelsRef.current
    if (value === 0 && current.every(level => level === 0)) return
    publishLevels([...current.slice(1), value])
  }
  const resetLevels = () => {
    if (levelsRef.current.every(level => level === 0)) return
    publishLevels(silentLevels)
  }
  const levelFeed = useMemo<DictationLevelFeed>(() => ({
    snapshot: () => levelsRef.current,
    subscribe: listener => {
      levelListenersRef.current.add(listener)
      return () => { levelListenersRef.current.delete(listener) }
    },
  }), [])
  const [micMuted, setMicMuted] = useState(false)
  const [unmuting, setUnmuting] = useState(false)
  const unmutingRef = useRef(false)
  const recognition = useRef<Capture | null>(null)
  const contextLocked = useScreenLocked()
  const screenLocked = Boolean(streaming.screenLocked) || contextLocked
  const screenLockedRef = useRef(screenLocked)
  screenLockedRef.current = screenLocked
  const contextCaptureKernel = useContext(LocalDeviceKernelContext)
  const captureKernelId = streaming.captureKernelId !== undefined ? streaming.captureKernelId : contextCaptureKernel
  const callbacks = useRef({ onWords, notify, onModelNeeded, streaming, captureKernelId })
  callbacks.current = { onWords, notify, onModelNeeded, streaming, captureKernelId }

  const discard = () => {
    const session = recognition.current
    recognition.current = null
    setPartialText("")
    resetLevels()
    session?.settle({ words: session.words, cancelled: true })
    try { session?.source.abort() } catch { /* Capture may already be released. */ }
  }
  const reportNotice = (code: Exclude<DictationFailure, "aborted" | "modelNeeded"> | "unsupported" | "startFailed" | "stopFailed") => {
    void loadRunner()
      .then(({ messageFor }) => callbacks.current.notify(messageFor(code)))
      .catch(() => callbacks.current.notify(fallbackNotice))
  }
  const stop = () => {
    const session = recognition.current
    if (!session || session.stopping) return
    if (!session.listening) {
      // Second tap / Escape before the microphone is keeping sound cancels startup cleanly.
      discard()
      setPhase("idle")
      return
    }
    session.stopping = true
    resetLevels()
    setPhase("transcribing")
    try { session.source.stop() } catch { discard(); setPhase("idle"); reportNotice("stopFailed") }
  }
  const finish = (): Promise<DictationFinishResult> => {
    const session = recognition.current
    if (!session) return Promise.resolve({ words: "", cancelled: false })
    const done = session.done
    if (!session.stopping) stop()
    return done
  }
  useEffect(() => { setPhase("idle"); setPartialText(""); resetLevels(); setMicMuted(false); return discard }, [target])
  useEffect(() => {
    if (!screenLocked) return
    discard()
    setPhase("idle")
    callbacks.current.notify(null)
  }, [screenLocked])
  useEffect(() => {
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return
      const session = recognition.current
      if (!session || session.stopping) return
      event.preventDefault()
      event.stopPropagation()
      stop()
    }
    document.addEventListener("keydown", escape, true)
    return () => document.removeEventListener("keydown", escape, true)
  }, [])

  useEffect(() => {
    const view = globalThis.window
    if (!view || typeof view.addEventListener !== "function") return
    const onPageHide = () => {
      discard()
      setPhase("idle")
    }
    view.addEventListener("pagehide", onPageHide)
    return () => view.removeEventListener("pagehide", onPageHide)
  }, [])

  const begin = (handoff?: BargeInHandoff) => {
    if (screenLockedRef.current) {
      abortHandoff(handoff)
      return
    }
    if (recognition.current) {
      discard()
      setPhase("idle")
    }
    setMicMuted(false)
    callbacks.current.notify(null)
    const options = callbacks.current.streaming
    const effectiveKernelId = callbacks.current.captureKernelId ?? options.kernelId
    if (!options.recorder || (handoff && (!options.recorder.beginLive || !effectiveKernelId))) {
      abortHandoff(handoff)
      if (!handoff) reportNotice("unsupported")
      return
    }
    let resolveDone!: (result: DictationFinishResult) => void
    let settled = false
    const done = new Promise<DictationFinishResult>(resolve => { resolveDone = resolve })
    const settle = (result: DictationFinishResult) => { if (!settled) { settled = true; resolveDone(result) } }
    const session: Capture = { listening: false, stopping: false, words: "", done, settle, source: { start() {}, stop() {}, abort() {} } }
    recognition.current = session; setPhase("starting"); setPartialText(""); resetLevels()
    const onError = (error: DictationFailure | "unsupported", message?: string) => {
      if (recognition.current !== session) return
      session.settle({ words: session.words, cancelled: error === "aborted" })
      discard(); setPhase("idle")
      setMicMuted(error === "micMuted")
      if (error === "modelNeeded") callbacks.current.onModelNeeded()
      else if (error !== "aborted") {
        if (message) callbacks.current.notify(message)
        else reportNotice(error)
      }
    }
    void loadRunner().then(({ createDictationCapture, messageFor }) => {
      if (recognition.current !== session || screenLockedRef.current) {
        abortHandoff(handoff)
        if (recognition.current === session) { discard(); setPhase("idle") }
        return
      }
      const inner = createDictationCapture({
        options: { ...options, captureKernelId: callbacks.current.captureKernelId },
        ...(handoff ? { handoff } : {}),
        onListening: () => {
          if (recognition.current === session && !session.stopping) {
            session.listening = true
            setPhase("listening")
          }
        },
        onPartial: text => { if (recognition.current === session) setPartialText(text) },
        onLevel: level => {
          if (recognition.current !== session || session.stopping) return
          pushLevel(level)
        },
        onWords: words => { if (recognition.current === session) { session.words = words; setPartialText(""); callbacks.current.onWords(words) } },
        onStopping: () => { if (recognition.current === session && !session.stopping) { session.stopping = true; resetLevels(); setPhase("transcribing") } },
        onNotice: notice => { if (recognition.current === session) callbacks.current.notify(messageFor(notice)) },
        onError: error => onError(error, error === "aborted" || error === "modelNeeded" ? undefined : messageFor(error)),
        onEnd: () => { if (recognition.current === session) { recognition.current = null; setPartialText(""); resetLevels(); setPhase("idle"); session.settle({ words: session.words, cancelled: false }) } },
      })
      if (!inner) { abortHandoff(handoff); onError("unsupported", messageFor("unsupported")); return }
      session.source = inner
      inner.start()
      if (session.stopping) inner.stop()
    }).catch(() => { abortHandoff(handoff); onError("stopped", fallbackNotice) })
  }

  const unmuteAndRetry = async () => {
    const { streaming: options, captureKernelId: deviceKernelId } = callbacks.current
    if (unmutingRef.current || !deviceKernelId || !options.navigator.requestKernel) return
    unmutingRef.current = true
    setUnmuting(true)
    try {
      const { unmuteMicrophone } = await loadRunner()
      const ok = await unmuteMicrophone(options.navigator, deviceKernelId)
      if (!ok) {
        callbacks.current.notify("Could not unmute microphone. Check Sound settings and try again.")
        return
      }
      setMicMuted(false)
      callbacks.current.notify(null)
      begin()
    } catch {
      callbacks.current.notify("Could not unmute microphone. Check Sound settings and try again.")
    } finally {
      unmutingRef.current = false
      setUnmuting(false)
    }
  }

  return {
    phase,
    partialText,
    levels: levelsRef.current,
    levelFeed,
    micMuted,
    canUnmuteMic: micMuted && Boolean(captureKernelId && streaming.navigator.requestKernel),
    unmuting,
    toggle: () => { if (recognition.current) stop(); else try { begin() } catch { discard(); setPhase("idle"); reportNotice("startFailed") } },
    finish,
    startFromBargeIn: handoff => { if (recognition.current) abortHandoff(handoff); else try { begin(handoff) } catch { abortHandoff(handoff); discard(); setPhase("idle") } },
    unmuteAndRetry,
    cancel: () => { setMicMuted(false); discard(); setPhase("idle") },
  }
}

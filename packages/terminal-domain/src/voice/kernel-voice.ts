// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Kernel voice (P1 Speak): the kernel the person is connected to owns speech synthesis,
// model downloads, spoken-version extraction, and Vault keys. Clients stay thin audio endpoints.
import { uploadRecording } from "../dictation/dictation-requests.js"
import type { KernelId, KernelLink, KernelRequest } from "../platform/kernel-link.js"

export type VoiceProvider = "local" | "openai" | "elevenlabs"

export type VoiceModelState =
  | { readonly state: "notDownloaded" }
  | { readonly state: "downloading"; readonly receivedBytes: number; readonly totalBytes: number }
  | { readonly state: "ready" }
  | { readonly state: "failed"; readonly reason: string }

export const voiceProviders: readonly { readonly id: VoiceProvider; readonly label: string }[] = [
  { id: "local", label: "On this machine (Piper)" },
  { id: "openai", label: "OpenAI" },
  { id: "elevenlabs", label: "ElevenLabs" },
]

export interface VoiceStatus {
  readonly configured: boolean
  readonly keyState: "notRequired" | "locked" | "missing" | "saved"
  readonly service: VoiceProvider
  /** Whether local Piper TTS is supported on this kernel's platform/architecture. */
  readonly localSupported: boolean
  /** A handle for the authenticated user, never the key value. */
  readonly vaultKey: string | null
  readonly modelId: string
  readonly modelSizeBytes: number
  readonly model: VoiceModelState
  readonly voice: string | null
  /** ISO 639-1 code, or null for the kernel default. */
  readonly language: string | null
  /** The person's own voice on calls from their number; null on a machine that cannot check it. */
  readonly ownerVoice: { readonly recordedAtMs: number | null } | null
}

export type VoiceServiceFailure =
  | "modelNeeded"
  | "vaultLocked"
  | "noKey"
  | "badKey"
  | "quota"
  | "network"
  | "kernelOutdated"
  | "kernelUnreachable"
  | "synthesisFailed"
  | "ownVoiceTooShort"
  | "ownVoiceUnclear"
  | "ownVoiceFailed"

export class VoiceServiceError extends Error {
  constructor(readonly failure: VoiceServiceFailure, message: string) {
    super(message)
    this.name = "VoiceServiceError"
  }
}

export interface VoiceContext {
  readonly sessionId: string
  readonly agentId: string
}

export interface VoiceUtterance {
  readonly utteranceId: string
  readonly spokenText: string
  readonly sampleRateHz: number
  readonly totalBytes: number
  readonly truncated: boolean
}

export interface VoiceAudioChunk {
  readonly utteranceId: string
  readonly offset: number
  readonly pcm: Uint8Array
  readonly eof: boolean
}

export interface ReadVoiceAudioOptions {
  readonly signal?: AbortSignal
  readonly onChunk?: (chunk: VoiceAudioChunk, utterance: VoiceUtterance) => void | Promise<void>
}

export interface SpokenAudio {
  readonly utterance: VoiceUtterance
  readonly pcm: Uint8Array
}

/** The P1 Speak calls of one kernel; failures arrive as `VoiceServiceError`. */
export interface VoiceCalls {
  status(): Promise<VoiceStatus>
  /** Starts or resumes the local Piper model download. Call only after the person agreed. */
  downloadModel(): Promise<VoiceStatus>
  setService(service: VoiceProvider | null): Promise<VoiceStatus>
  saveKey(vaultKey: string, value: string): Promise<VoiceStatus>
  setVoice(voice: string | null): Promise<VoiceStatus>
  setLanguage(language: string | null): Promise<VoiceStatus>
  /** Records how the person sounds from 16 kHz mono s16le PCM of their microphone; the machine does not keep the recording. */
  recordOwnerVoice(pcm: Uint8Array): Promise<VoiceStatus>
  deleteOwnerVoice(): Promise<VoiceStatus>
  speakText(text: string, options?: { readonly raw?: boolean; readonly context?: VoiceContext }): Promise<VoiceUtterance>
  speakAgentAnswer(sessionId: string, agentId: string, promptId?: string | null): Promise<VoiceUtterance>
  readAudioChunk(utteranceId: string, offset: number): Promise<VoiceAudioChunk>
  /** Reads chunks in order until `eof`, cancelling on the kernel if `signal` aborts. */
  readAllAudio(utterance: VoiceUtterance, options?: ReadVoiceAudioOptions): Promise<Uint8Array>
  cancelSpeak(utteranceId?: string | null): Promise<string | null>
  speakTextAudio(text: string, options?: ReadVoiceAudioOptions & { readonly raw?: boolean; readonly context?: VoiceContext }): Promise<SpokenAudio>
  speakAgentAnswerAudio(sessionId: string, agentId: string, options?: ReadVoiceAudioOptions & { readonly promptId?: string | null }): Promise<SpokenAudio>
}

export interface KernelVoice {
  status(kernelId: KernelId): Promise<VoiceStatus>
  downloadModel(kernelId: KernelId): Promise<VoiceStatus>
  setService(kernelId: KernelId, service: VoiceProvider | null): Promise<VoiceStatus>
  saveKey(kernelId: KernelId, vaultKey: string, value: string): Promise<VoiceStatus>
  setVoice(kernelId: KernelId, voice: string | null): Promise<VoiceStatus>
  setLanguage(kernelId: KernelId, language: string | null): Promise<VoiceStatus>
  recordOwnerVoice(kernelId: KernelId, pcm: Uint8Array): Promise<VoiceStatus>
  deleteOwnerVoice(kernelId: KernelId): Promise<VoiceStatus>
  speakText(kernelId: KernelId, text: string, options?: { readonly raw?: boolean; readonly context?: VoiceContext }): Promise<VoiceUtterance>
  speakAgentAnswer(kernelId: KernelId, sessionId: string, agentId: string, promptId?: string | null): Promise<VoiceUtterance>
  readAudioChunk(kernelId: KernelId, utteranceId: string, offset: number): Promise<VoiceAudioChunk>
  readAllAudio(kernelId: KernelId, utterance: VoiceUtterance, options?: ReadVoiceAudioOptions): Promise<Uint8Array>
  cancelSpeak(kernelId: KernelId, utteranceId?: string | null): Promise<string | null>
  speakTextAudio(kernelId: KernelId, text: string, options?: ReadVoiceAudioOptions & { readonly raw?: boolean; readonly context?: VoiceContext }): Promise<SpokenAudio>
  speakAgentAnswerAudio(kernelId: KernelId, sessionId: string, agentId: string, options?: ReadVoiceAudioOptions & { readonly promptId?: string | null }): Promise<SpokenAudio>
  close(): Promise<void>
}

export type VoiceModelView =
  | { readonly kind: "checking" }
  | { readonly kind: "ask"; readonly sizeBytes: number }
  | { readonly kind: "downloading"; readonly percent: number }
  | { readonly kind: "ready" }
  | { readonly kind: "failed"; readonly reason: string }

// Cloud TTS may prompt for Vault passphrase + lease (60s each) before synthesis completes.
const speakTimeoutMs = 120_000 + 2 * 60_000
const modelPollMs = 500
// The first recording also fetches the 28 MB model.
const recordOwnerVoiceTimeoutMs = 5 * 60_000

function abortError(): Error {
  const error = new Error("Speech playback was aborted.")
  error.name = "AbortError"
  return error
}

export function isVoiceAbortError(error: unknown): boolean {
  return error instanceof Error && error.name === "AbortError"
}

function decodeBase64(encoded: string): Uint8Array {
  if (!encoded) return new Uint8Array(0)
  const binary = atob(encoded)
  const bytes = new Uint8Array(binary.length)
  for (let index = 0; index < binary.length; index++) bytes[index] = binary.charCodeAt(index)
  return bytes
}

function concatBytes(parts: readonly Uint8Array[], totalLength: number): Uint8Array {
  const joined = new Uint8Array(totalLength)
  let offset = 0
  for (const part of parts) {
    joined.set(part, offset)
    offset += part.length
  }
  return joined
}

const errorCode = (error: unknown): string | null => /code=([a-z_]+)/.exec(error instanceof Error ? error.message : "")?.[1] ?? null

function failureOf(error: unknown): VoiceServiceError {
  if (error instanceof VoiceServiceError) return error
  const message = error instanceof Error ? error.message : String(error)
  const code = errorCode(error)
  const mapped: Record<string, VoiceServiceFailure> = {
    voice_model_missing: "modelNeeded",
    voice_vault_locked: "vaultLocked",
    voice_no_key: "noKey",
    voice_bad_key: "badKey",
    voice_quota: "quota",
    voice_network: "network",
    owner_voice_too_short: "ownVoiceTooShort",
    owner_voice_unclear: "ownVoiceUnclear",
  }
  if (code && mapped[code]) return new VoiceServiceError(mapped[code], message)
  if (code?.startsWith("owner_voice_")) return new VoiceServiceError("ownVoiceFailed", message)
  if (code?.startsWith("voice_")) return new VoiceServiceError("synthesisFailed", message)
  if (/unknown variant|Voice/i.test(message) && !/timed out|unreachable/i.test(message)) {
    return new VoiceServiceError("kernelOutdated", message)
  }
  return new VoiceServiceError("kernelUnreachable", message)
}

function statusOf(reply: unknown): VoiceStatus {
  const result = (reply as { Voice?: { result?: { event?: string; status?: Record<string, unknown> } } }).Voice?.result
  const status = result?.event === "status" ? result.status : undefined
  const model = status?.model as { state?: string; received_bytes?: number; total_bytes?: number; reason?: string } | undefined
  const modelSizeBytes = status?.model_size_bytes
  const modelId = status?.model_id
  if (!model || typeof modelSizeBytes !== "number" || typeof modelId !== "string") {
    throw new VoiceServiceError("kernelOutdated", "The machine did not answer with a voice status.")
  }
  const service = status?.service
  if (service !== "local" && service !== "openai" && service !== "elevenlabs") {
    throw new VoiceServiceError("kernelOutdated", "The machine reported an unknown voice service.")
  }
  if (service !== "local" && typeof status?.vault_key !== "string") {
    throw new VoiceServiceError("kernelOutdated", "The machine did not provide a Vault handle for the voice service.")
  }
  if (typeof status?.configured !== "boolean") {
    throw new VoiceServiceError("kernelOutdated", "The machine voice status is missing configuration state.")
  }
  const keyStates = { not_required: "notRequired", locked: "locked", missing: "missing", saved: "saved" } as const
  const keyState = keyStates[status?.key_state as keyof typeof keyStates]
  if (!keyState) throw new VoiceServiceError("kernelOutdated", "The machine reported an unknown voice key state.")
  const ownerVoice = status?.owner_voice as { recorded_at_ms?: number | null } | null | undefined
  const common = {
    configured: status.configured,
    keyState,
    service,
    localSupported: status?.local_supported !== false,
    vaultKey: typeof status?.vault_key === "string" ? status.vault_key : null,
    modelId,
    modelSizeBytes,
    voice: typeof status?.voice === "string" ? status.voice : null,
    language: typeof status?.language === "string" ? status.language : null,
    ownerVoice: ownerVoice ? { recordedAtMs: ownerVoice.recorded_at_ms ?? null } : null,
  } as const
  switch (model.state) {
    case "not_downloaded": return { ...common, model: { state: "notDownloaded" } }
    case "downloading": return { ...common, model: { state: "downloading", receivedBytes: model.received_bytes ?? 0, totalBytes: model.total_bytes ?? modelSizeBytes } }
    case "ready": return { ...common, model: { state: "ready" } }
    case "failed": return { ...common, model: { state: "failed", reason: model.reason ?? "The voice model download failed." } }
    default: throw new VoiceServiceError("kernelOutdated", "The machine reported an unknown voice model state.")
  }
}

function utteranceOf(reply: unknown): VoiceUtterance {
  const result = (reply as { Voice?: { result?: Record<string, unknown> } }).Voice?.result
  if (
    result?.event !== "utterance_ready"
    || typeof result.utterance_id !== "string"
    || typeof result.spoken_text !== "string"
    || typeof result.sample_rate_hz !== "number"
    || typeof result.total_bytes !== "number"
  ) {
    throw new VoiceServiceError("synthesisFailed", "The machine did not return a synthesized utterance.")
  }
  return {
    utteranceId: result.utterance_id,
    spokenText: result.spoken_text,
    sampleRateHz: result.sample_rate_hz,
    totalBytes: result.total_bytes,
    truncated: result.truncated === true,
  }
}

function chunkOf(reply: unknown): VoiceAudioChunk {
  const result = (reply as { Voice?: { result?: Record<string, unknown> } }).Voice?.result
  if (
    result?.event !== "audio_chunk"
    || typeof result.utterance_id !== "string"
    || typeof result.offset !== "number"
    || typeof result.pcm_base64 !== "string"
    || typeof result.eof !== "boolean"
  ) {
    throw new VoiceServiceError("synthesisFailed", "The machine did not return an audio chunk.")
  }
  return {
    utteranceId: result.utterance_id,
    offset: result.offset,
    pcm: decodeBase64(result.pcm_base64),
    eof: result.eof,
  }
}

type Send = (request: KernelRequest, options?: { readonly timeoutMs?: number }) => Promise<unknown>

/** Voice calls over any kernel request sender; failures arrive as `VoiceServiceError`. */
export function voiceCalls(send: Send): VoiceCalls {
  const command = async (body: Record<string, unknown>, timeoutMs?: number) => {
    try {
      return await send({ Voice: { command: body } }, timeoutMs ? { timeoutMs } : undefined)
    } catch (error) {
      throw failureOf(error)
    }
  }

  const cancelSpeak = async (utteranceId: string | null = null): Promise<string | null> => {
    const reply = await command({ op: "cancel_speak", utterance_id: utteranceId }) as { Voice?: { result?: { event?: string; utterance_id?: string | null } } }
    const result = reply.Voice?.result
    if (result?.event !== "cancelled") throw new VoiceServiceError("synthesisFailed", "The machine did not confirm cancelling speech.")
    return typeof result.utterance_id === "string" ? result.utterance_id : null
  }

  const readAudioChunk = async (utteranceId: string, offset: number): Promise<VoiceAudioChunk> =>
    chunkOf(await command({ op: "read_audio_chunk", utterance_id: utteranceId, offset }))

  const readAllAudio = async (utterance: VoiceUtterance, options?: ReadVoiceAudioOptions): Promise<Uint8Array> => {
    const signal = options?.signal
    let cancelled = false
    const cancelRemote = () => {
      if (cancelled) return
      cancelled = true
      void cancelSpeak(utterance.utteranceId).catch(() => {})
    }
    if (signal?.aborted) {
      cancelRemote()
      throw abortError()
    }
    signal?.addEventListener("abort", cancelRemote, { once: true })
    const parts: Uint8Array[] = []
    let total = 0
    let offset = 0
    try {
      for (;;) {
        if (signal?.aborted) {
          cancelRemote()
          throw abortError()
        }
        const chunk = await readAudioChunk(utterance.utteranceId, offset)
        if (signal?.aborted) {
          cancelRemote()
          throw abortError()
        }
        if (chunk.pcm.length > 0) {
          parts.push(chunk.pcm)
          total += chunk.pcm.length
          offset += chunk.pcm.length
        }
        await options?.onChunk?.(chunk, utterance)
        if (signal?.aborted) {
          cancelRemote()
          throw abortError()
        }
        if (chunk.eof) return concatBytes(parts, total)
        if (chunk.pcm.length === 0) {
          throw new VoiceServiceError("synthesisFailed", "The machine returned an empty non-terminal audio chunk.")
        }
      }
    } finally {
      signal?.removeEventListener("abort", cancelRemote)
    }
  }

  const speakText = async (text: string, options?: { readonly raw?: boolean; readonly context?: VoiceContext }): Promise<VoiceUtterance> => {
    const body: Record<string, unknown> = { op: "speak_text", text }
    if (options?.raw !== undefined) body.raw = options.raw
    if (options?.context) body.context = { session_id: options.context.sessionId, agent_id: options.context.agentId }
    return utteranceOf(await command(body, speakTimeoutMs))
  }

  const speakAgentAnswer = async (sessionId: string, agentId: string, promptId?: string | null): Promise<VoiceUtterance> => {
    const body: Record<string, unknown> = { op: "speak_agent_answer", session_id: sessionId, agent_id: agentId }
    if (promptId !== undefined) body.prompt_id = promptId
    return utteranceOf(await command(body, speakTimeoutMs))
  }

  const speakWithAbort = async (start: () => Promise<VoiceUtterance>, options?: ReadVoiceAudioOptions): Promise<SpokenAudio> => {
    const signal = options?.signal
    if (signal?.aborted) throw abortError()
    let cancelled = false
    const onStartAbort = () => {
      if (cancelled) return
      cancelled = true
      void cancelSpeak(null).catch(() => {})
    }
    signal?.addEventListener("abort", onStartAbort, { once: true })
    let utterance: VoiceUtterance
    try {
      utterance = await start()
    } finally {
      signal?.removeEventListener("abort", onStartAbort)
    }
    if (signal?.aborted) {
      void cancelSpeak(utterance.utteranceId).catch(() => {})
      throw abortError()
    }
    const pcm = await readAllAudio(utterance, options)
    return { utterance, pcm }
  }

  return {
    status: async () => statusOf(await command({ op: "status" })),
    downloadModel: async () => statusOf(await command({ op: "download_model" })),
    setService: async service => statusOf(await command(service === null ? { op: "clear_service" } : { op: "set_service", service })),
    async saveKey(vaultKey, value) {
      if (!vaultKey) throw new VoiceServiceError("noKey", "Choose a voice service before saving its API key.")
      try {
        const vault = await send({ GetCredentialVaultStatus: null }) as { CredentialVaultStatus?: { status?: { unlocked?: boolean } } }
        if (vault.CredentialVaultStatus?.status?.unlocked !== true) throw new VoiceServiceError("vaultLocked", "Vault locked")
        const reply = await send({ SetCredentialSecret: { key: vaultKey, value } }) as { CredentialSecretStored?: { key?: string } }
        if (reply.CredentialSecretStored?.key !== vaultKey) throw new VoiceServiceError("noKey", "The machine did not confirm saving the API key.")
      } catch (error) {
        if (error instanceof VoiceServiceError) throw error
        throw new VoiceServiceError("noKey", "The API key could not be saved. Check your machine and Vault, then try again.")
      }
      return statusOf(await command({ op: "status" }))
    },
    setVoice: async voice => statusOf(await command({ op: "set_voice", voice })),
    setLanguage: async language => statusOf(await command({ op: "set_language", language })),
    async recordOwnerVoice(pcm) {
      const uploadId = await uploadRecording(send, pcm).catch(error => { throw failureOf(error) })
      return statusOf(await command({ op: "record_owner_voice", upload_id: uploadId }, recordOwnerVoiceTimeoutMs))
    },
    deleteOwnerVoice: async () => statusOf(await command({ op: "delete_owner_voice" })),
    speakText,
    speakAgentAnswer,
    readAudioChunk,
    readAllAudio,
    cancelSpeak,
    speakTextAudio: (text, options) => speakWithAbort(() => speakText(text, options), options),
    speakAgentAnswerAudio: (sessionId, agentId, options) => speakWithAbort(() => speakAgentAnswer(sessionId, agentId, options?.promptId), options),
  }
}

export function startKernelVoice(open: (kernelId: KernelId) => KernelLink): KernelVoice {
  const links = new Map<KernelId, KernelLink>()
  let closed = false
  const use = async <T>(kernelId: KernelId, work: (calls: VoiceCalls) => Promise<T>): Promise<T> => {
    if (closed) throw new VoiceServiceError("kernelUnreachable", "Voice is closed. Reopen the terminal.")
    let link = links.get(kernelId)
    if (link && (link.status().state === "unreachable" || link.status().state === "access-expired")) {
      void link.close().catch(() => {})
      links.delete(kernelId)
      link = undefined
    }
    if (!link) {
      link = open(kernelId)
      links.set(kernelId, link)
    }
    const active = link
    return work(voiceCalls((request, options) => active.send(request, options)))
  }
  return {
    status: kernelId => use(kernelId, calls => calls.status()),
    downloadModel: kernelId => use(kernelId, calls => calls.downloadModel()),
    setService: (kernelId, service) => use(kernelId, calls => calls.setService(service)),
    saveKey: (kernelId, vaultKey, value) => use(kernelId, calls => calls.saveKey(vaultKey, value)),
    setVoice: (kernelId, voice) => use(kernelId, calls => calls.setVoice(voice)),
    setLanguage: (kernelId, language) => use(kernelId, calls => calls.setLanguage(language)),
    recordOwnerVoice: (kernelId, pcm) => use(kernelId, calls => calls.recordOwnerVoice(pcm)),
    deleteOwnerVoice: kernelId => use(kernelId, calls => calls.deleteOwnerVoice()),
    speakText: (kernelId, text, options) => use(kernelId, calls => calls.speakText(text, options)),
    speakAgentAnswer: (kernelId, sessionId, agentId, promptId) => use(kernelId, calls => calls.speakAgentAnswer(sessionId, agentId, promptId)),
    readAudioChunk: (kernelId, utteranceId, offset) => use(kernelId, calls => calls.readAudioChunk(utteranceId, offset)),
    readAllAudio: (kernelId, utterance, options) => use(kernelId, calls => calls.readAllAudio(utterance, options)),
    cancelSpeak: (kernelId, utteranceId) => use(kernelId, calls => calls.cancelSpeak(utteranceId)),
    speakTextAudio: (kernelId, text, options) => use(kernelId, calls => calls.speakTextAudio(text, options)),
    speakAgentAnswerAudio: (kernelId, sessionId, agentId, options) => use(kernelId, calls => calls.speakAgentAnswerAudio(sessionId, agentId, options)),
    async close() {
      closed = true
      await Promise.all([...links.values()].map(link => link.close().catch(() => {})))
      links.clear()
    },
  }
}

export function voiceModelViewOfStatus(status: VoiceStatus): VoiceModelView {
  if (status.service !== "local") return { kind: "ready" }
  switch (status.model.state) {
    case "notDownloaded": return { kind: "ask", sizeBytes: status.modelSizeBytes }
    case "downloading": return { kind: "downloading", percent: Math.min(100, Math.floor(status.model.receivedBytes * 100 / Math.max(1, status.model.totalBytes))) }
    case "ready": return { kind: "ready" }
    case "failed": return { kind: "failed", reason: status.model.reason }
  }
}

/** Reports the kernel's local voice model state and keeps polling while it downloads. */
export function followVoiceModel(options: {
  readonly calls: Pick<VoiceCalls, "status" | "downloadModel">
  readonly onView: (view: VoiceModelView) => void
  readonly onError: (error: VoiceServiceError) => void
  readonly schedule?: (run: () => void, ms: number) => () => void
}): { readonly agree: () => void; readonly stop: () => void } {
  const { calls } = options
  const schedule = options.schedule ?? ((run, ms) => { const timer = setTimeout(run, ms); return () => clearTimeout(timer) })
  let stopped = false
  let cancel: (() => void) | null = null
  const show = (status: VoiceStatus) => {
    if (stopped) return
    const view = voiceModelViewOfStatus(status)
    options.onView(view)
    if (view.kind === "downloading") cancel = schedule(poll, modelPollMs)
  }
  const failed = (error: unknown) => {
    if (!stopped) options.onError(error instanceof VoiceServiceError ? error : new VoiceServiceError("kernelUnreachable", String(error)))
  }
  const poll = () => { cancel = null; void calls.status().then(show, failed) }
  options.onView({ kind: "checking" })
  poll()
  return {
    agree: () => { if (!stopped) void calls.downloadModel().then(show, failed) },
    stop: () => { stopped = true; cancel?.() },
  }
}

interface VoiceLinkSource {
  readonly openViewLink: (kernelId: KernelId) => KernelLink
  readonly onClose?: (listener: () => void | Promise<void>) => () => void
}

let navigatorVoices: WeakMap<VoiceLinkSource, KernelVoice> | undefined

/** Shared lazy KernelVoice instance for a Navigator so voice code stays out of the initial bundle. */
export function kernelVoiceFor(source: VoiceLinkSource): KernelVoice {
  navigatorVoices ??= new WeakMap()
  let voice = navigatorVoices.get(source)
  if (!voice) {
    voice = startKernelVoice(kernelId => source.openViewLink(kernelId))
    navigatorVoices.set(source, voice)
    const created = voice
    source.onClose?.(() => {
      navigatorVoices?.delete(source)
      return created.close()
    })
  }
  return voice
}

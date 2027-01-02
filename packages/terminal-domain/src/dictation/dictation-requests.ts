// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelRequest } from "../platform/kernel-link.js"
import { DictationServiceError, type DictationServiceFailure } from "./dictation-error.js"
import type { DictationBetterModel, DictationCalls, DictationModelState, DictationServiceOrigin, DictationStatus } from "./kernel-dictation.js"

const chunkBytes = 256 * 1024
// Bounded timeouts so a stalled or offline relay never hangs mic startup for 10 minutes (row 1430).
const statusTimeoutMs = 8_000
const appendTimeoutMs = 15_000
// The kernel can ask for a passphrase and a lease (60 seconds each) before transcribing.
const transcribeTimeoutMs = 120_000 + 2 * 60_000
let recordings = 0

function base64(bytes: Uint8Array): string {
  const native = (bytes as Uint8Array & { toBase64?: () => string }).toBase64
  if (typeof native === "function") return native.call(bytes)
  let binary = ""
  for (let index = 0; index < bytes.length; index += 0x8000) binary += String.fromCharCode(...bytes.subarray(index, index + 0x8000))
  return btoa(binary)
}

const errorCode = (error: unknown): string | null => {
  if (typeof error === "object" && error !== null && typeof (error as { code?: unknown }).code === "string") {
    return (error as { code: string }).code
  }
  return /code=([a-z_]+)/.exec(error instanceof Error ? error.message : "")?.[1] ?? null
}

export function dictationFailureOf(error: unknown): DictationServiceError {
  if (error instanceof DictationServiceError) return error
  const message = error instanceof Error ? error.message : String(error)
  const code = errorCode(error)
  if (code === "device_locked") return Object.assign(new DictationServiceError("kernelUnreachable", message), { code })
  const providerFailures: Record<string, DictationServiceFailure> = { dictation_service_changed: "serviceChanged", dictation_no_key: "noKey", dictation_vault_locked: "vaultLocked", dictation_bad_key: "badKey", dictation_quota: "quota", dictation_network: "network", dictation_mic_muted: "micMuted", dictation_mobile_data: "mobileData", dictation_audio_too_long: "tooLong", dictation_busy: "busy" }
  if (code && providerFailures[code]) return new DictationServiceError(providerFailures[code], message)
  if (code === "dictation_model_missing") return new DictationServiceError("modelNeeded", message)
  if (code?.startsWith("dictation_")) return new DictationServiceError("transcriptionFailed", message)
  // A kernel without the request answers with a protocol error that names the unknown variant.
  if (/unknown variant|Dictation/i.test(message) && !/timed out|unreachable/i.test(message)) return new DictationServiceError("kernelOutdated", message)
  return new DictationServiceError("kernelUnreachable", message)
}

const failureOf = dictationFailureOf

interface WireModelState { readonly state?: string; readonly received_bytes?: number; readonly total_bytes?: number; readonly reason?: string }

function statusOf(reply: unknown): DictationStatus {
  const result = (reply as { Dictation?: { result?: { event?: string; status?: Record<string, unknown> } } }).Dictation?.result
  const status = result?.event === "status" ? result.status : undefined
  const model = status?.model as WireModelState | undefined
  const modelSizeBytes = status?.model_size_bytes, modelId = status?.model_id
  if (!model || typeof modelSizeBytes !== "number" || typeof modelId !== "string") throw new DictationServiceError("kernelOutdated", "The machine did not answer with a dictation status.")
  const service = status?.service
  if (service !== "local" && service !== "openai" && service !== "elevenlabs") throw new DictationServiceError("kernelOutdated", "The machine reported an unknown speech service.")
  if (service !== "local" && typeof status?.vault_key !== "string") throw new DictationServiceError("kernelOutdated", "The machine did not provide a Vault handle for the speech service.")
  if (typeof status?.configured !== "boolean") throw new DictationServiceError("kernelOutdated", "Dictation Settings requires machine protocol 603 or newer.")
  const configured = status.configured
  const keyStates = { not_required: "notRequired", locked: "locked", missing: "missing", saved: "saved" } as const
  const keyState = keyStates[status?.key_state as keyof typeof keyStates]
  if (!keyState) throw new DictationServiceError("kernelOutdated", "Dictation Settings requires machine protocol 603 or newer.")
  const languages = status?.languages
  if (!Array.isArray(languages) || !languages.every(code => typeof code === "string") || typeof status?.auto_detect !== "boolean" || typeof status?.languages_chosen !== "boolean") {
    throw new DictationServiceError("kernelOutdated", "Dictation languages require machine protocol 1041 or newer.")
  }
  const common = { configured, keyState, service, vaultKey: typeof status?.vault_key === "string" ? status.vault_key : null, languages: languages as string[], autoDetect: status.auto_detect, languagesChosen: status.languages_chosen, serviceOrigin: serviceOriginOf(status?.service_origin) } as const
  return { ...common, modelId, modelSizeBytes, model: modelStateOf(model, modelSizeBytes), better: betterOf(status?.better) }
}

function serviceOriginOf(value: unknown): DictationServiceOrigin | null {
  if (typeof value !== "object" || value === null) return null
  const { by, at_ms: atMs } = value as Record<string, unknown>
  if ((by !== "settings" && by !== "agent" && by !== "cli" && by !== "transfer") || typeof atMs !== "number") return null
  return { by, atMs }
}

function modelStateOf(model: WireModelState, sizeBytes: number): DictationModelState {
  switch (model.state) {
    case "not_downloaded": return { state: "notDownloaded" }
    case "downloading": return { state: "downloading", receivedBytes: model.received_bytes ?? 0, totalBytes: model.total_bytes ?? sizeBytes }
    case "ready": return { state: "ready" }
    case "failed": return { state: "failed", reason: model.reason ?? "The model download failed." }
    default: throw new DictationServiceError("kernelOutdated", "The machine reported an unknown dictation model state.")
  }
}

/** Absent on a machine with one model and on one from before local protocol 1082. */
function betterOf(value: unknown): DictationBetterModel | null {
  if (typeof value !== "object" || value === null) return null
  const { model_id: modelId, size_bytes: sizeBytes, free_bytes_needed: freeBytesNeeded, memory_bytes: memoryBytes, model, in_use: inUse, small_model_ready: smallModelReady } = value as Record<string, unknown>
  if (typeof modelId !== "string" || typeof sizeBytes !== "number" || typeof freeBytesNeeded !== "number" || typeof memoryBytes !== "number" || typeof model !== "object" || model === null || typeof inUse !== "boolean" || typeof smallModelReady !== "boolean") {
    throw new DictationServiceError("kernelOutdated", "The machine reported an incomplete better speech model.")
  }
  return { modelId, sizeBytes, freeBytesNeeded, memoryBytes, model: modelStateOf(model, sizeBytes), inUse, smallModelReady }
}

/** Sends a finished recording in parts and returns the id it has on the machine. */
export async function uploadRecording(send: Send, pcm: Uint8Array): Promise<string> {
  const uploadId = `dictation-${Date.now().toString(36)}-${++recordings}`
  for (let offset = 0; offset < pcm.length; offset += chunkBytes) {
    const append = { op: "append_audio", upload_id: uploadId, offset, pcm_base64: base64(pcm.subarray(offset, offset + chunkBytes)) }
    await send({ Dictation: { command: append } }, { timeoutMs: appendTimeoutMs })
  }
  return uploadId
}

type Send = (request: KernelRequest, options?: { readonly timeoutMs?: number }) => Promise<unknown>

/** Dictation over any way of sending one kernel a request; failures arrive as `DictationServiceError`. */
export function dictationCalls(send: Send): DictationCalls {
  const command = async (body: Record<string, unknown>, timeoutMs?: number) => {
    try { return await send({ Dictation: { command: body } }, timeoutMs ? { timeoutMs } : undefined) } catch (error) { throw failureOf(error) }
  }
  return {
    status: async () => statusOf(await command({ op: "status" }, statusTimeoutMs)),
    downloadModel: async () => statusOf(await command({ op: "download_model" })),
    downloadBetterModel: async mobileData => statusOf(await command({ op: "download_better_model", mobile_data: mobileData })),
    useBetterModel: async on => statusOf(await command({ op: "use_better_model", on })),
    setService: async (service, origin) => statusOf(await command(service === null ? { op: "clear_service" } : { op: "set_service", service, ...(origin ? { origin: { by: origin.by, at_ms: origin.atMs } } : {}) }, statusTimeoutMs)),
    async saveKey(vaultKey, value) {
      if (!vaultKey) throw new DictationServiceError("noKey", "Choose a speech service before saving its API key.")
      try {
        const vault = await send({ GetCredentialVaultStatus: null }) as { CredentialVaultStatus?: { status?: { unlocked?: boolean } } }
        if (vault.CredentialVaultStatus?.status?.unlocked !== true) throw new DictationServiceError("vaultLocked", "Vault locked")
        const reply = await send({ SetCredentialSecret: { key: vaultKey, value } }) as { CredentialSecretStored?: { key?: string } }
        if (reply.CredentialSecretStored?.key !== vaultKey) throw new DictationServiceError("noKey", "The machine did not confirm saving the API key.")
      } catch (error) {
        if (error instanceof DictationServiceError) throw error
        throw new DictationServiceError("noKey", "The API key could not be saved. Check your machine and Vault, then try again.")
      }
      return statusOf(await command({ op: "status" }))
    },
    setLanguages: async (languages, autoDetect) => statusOf(await command({ op: "set_languages", languages: [...languages], auto_detect: autoDetect })),
    async transcribe(pcm, context) {
      const uploadId = await uploadRecording(send, pcm).catch(error => { throw failureOf(error) })
      const reply = await command({ op: "transcribe", upload_id: uploadId, ...(context ? { context: { session_id: context.sessionId, agent_id: context.agentId } } : {}) }, transcribeTimeoutMs) as { Dictation?: { result?: { event?: string; text?: string } } }
      const result = reply.Dictation?.result
      if (result?.event !== "transcript" || typeof result.text !== "string") throw new DictationServiceError("transcriptionFailed", "The machine did not return a transcript.")
      return result.text
    },
  }
}

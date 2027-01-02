// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Kernel dictation: the kernel the person is connected to downloads the speech model on first use
// and turns recorded speech into text locally or through the person's chosen speech service.
import { createStore, type Store } from "../store.js"
import type { KernelId, KernelLink } from "../platform/kernel-link.js"
import { DictationServiceError, type DictationServiceFailure } from "./dictation-error.js"

export { DictationServiceError, type DictationServiceFailure }

export type DictationModelState =
  | { readonly state: "notDownloaded" }
  | { readonly state: "downloading"; readonly receivedBytes: number; readonly totalBytes: number }
  | { readonly state: "ready" }
  | { readonly state: "failed"; readonly reason: string }

export type DictationProvider = "local" | "openai" | "elevenlabs"
export type DictationServiceOriginKind = "settings" | "agent" | "cli" | "transfer"
export interface DictationServiceOrigin {
  readonly by: DictationServiceOriginKind
  readonly atMs: number
}
export const dictationMinimumProtocolVersion = 603
export const dictationProviders: readonly { readonly id: DictationProvider; readonly label: string }[] = [{ id: "local", label: "On this machine" }, { id: "openai", label: "OpenAI" }, { id: "elevenlabs", label: "ElevenLabs" }]

/** A speech model that makes fewer mistakes than the small one, with everything it needs. */
export interface DictationBetterModel {
  readonly modelId: string
  /** The whole download: the model and the speech library it needs. */
  readonly sizeBytes: number
  readonly freeBytesNeeded: number
  readonly memoryBytes: number
  readonly model: DictationModelState
  readonly inUse: boolean
  /** The small model is there, so the person can go back to it. */
  readonly smallModelReady: boolean
}

export interface DictationStatus {
  readonly configured: boolean
  readonly keyState: "notRequired" | "locked" | "missing" | "saved"
  readonly service: DictationProvider
  /** A handle for the authenticated user, never the key value. */
  readonly vaultKey: string | null
  readonly modelId: string
  readonly modelSizeBytes: number
  readonly model: DictationModelState
  /** Offered on a phone; null where this machine has only one model. */
  readonly better: DictationBetterModel | null
  /** The person's recognition languages (ISO 639-1, main first); the phone's language until they choose. */
  readonly languages: readonly string[]
  /** Any language is recognized; `languages` stays what the person listed. */
  readonly autoDetect: boolean
  /** The person chose; otherwise `languages` is the phone's language. */
  readonly languagesChosen: boolean
  /** Who explicitly chose the dictation service and when; null/undefined if unattributed. */
  readonly serviceOrigin?: DictationServiceOrigin | null
}

/** Single UI/domain check for whether dictation requires an API key (Row 3424):
 * true ONLY when a remote service was explicitly chosen for dictation (with an origin) and its
 * key is missing. Local dictation and unattributed old marks never ask for a key. */
export function dictationRequiresApiKey(status: DictationStatus): boolean {
  return status.service !== "local" && status.serviceOrigin != null && status.keyState === "missing"
}

/** The dictation calls of one kernel. */
export interface DictationContext { readonly sessionId: string; readonly agentId: string }

export interface DictationCalls {
  status(): Promise<DictationStatus>
  /** Starts or resumes the model download. Call it only after the person agreed. */
  downloadModel(): Promise<DictationStatus>
  /** Fetches the better model. Off Wi-Fi it fails with `mobileData` until the person agrees to that as well. */
  downloadBetterModel(mobileData: boolean): Promise<DictationStatus>
  useBetterModel(on: boolean): Promise<DictationStatus>
  setService(service: DictationProvider | null, origin?: DictationServiceOrigin): Promise<DictationStatus>
  saveKey(vaultKey: string, value: string): Promise<DictationStatus>
  /** One language is always used, several are detected among themselves; `autoDetect` recognizes any language. */
  setLanguages(languages: readonly string[], autoDetect: boolean): Promise<DictationStatus>
  /** `pcm` is 16 kHz mono signed 16-bit little-endian audio. Resolves with the spoken text ("" for silence). */
  transcribe(pcm: Uint8Array, context?: DictationContext): Promise<string>
}

export interface KernelDictation {
  readonly problems: Store<Readonly<Record<string, string | null>>>
  setProblem(target: string, message: string | null): void
  setService(kernelId: KernelId, service: DictationProvider | null): Promise<DictationStatus>
  setLanguages(kernelId: KernelId, languages: readonly string[], autoDetect: boolean): Promise<DictationStatus>
  saveKey(kernelId: KernelId, vaultKey: string, value: string): Promise<DictationStatus>
  status(kernelId: KernelId): Promise<DictationStatus>
  downloadModel(kernelId: KernelId): Promise<DictationStatus>
  downloadBetterModel(kernelId: KernelId, mobileData: boolean): Promise<DictationStatus>
  useBetterModel(kernelId: KernelId, on: boolean): Promise<DictationStatus>
  transcribe(kernelId: KernelId, pcm: Uint8Array, context?: DictationContext): Promise<string>
  close(): Promise<void>
}

export function startKernelDictation(open: (kernelId: KernelId) => KernelLink): KernelDictation {
  const links = new Map<KernelId, KernelLink>()
  const problems = createStore<Readonly<Record<string, string | null>>>({})
  let closed = false
  const use = async <T>(kernelId: KernelId, work: (calls: DictationCalls) => Promise<T>): Promise<T> => {
    // A close during the first download must not reopen a link.
    const { dictationCalls } = await import("./dictation-requests.js")
    if (closed) throw new DictationServiceError("kernelUnreachable", "Dictation is closed. Reopen the terminal.")
    let link = links.get(kernelId)
    // Replace links that are unreachable, access-expired, or stuck reconnecting after a relay drop (row 1430).
    const linkState = link?.status().state
    if (link && (linkState === "unreachable" || linkState === "access-expired" || linkState === "reconnecting")) {
      void link.close().catch(() => {})
      links.delete(kernelId)
      link = undefined
    }
    if (!link) { link = open(kernelId); links.set(kernelId, link) }
    const active = link
    const connection = active.status()
    if (connection.state === "ready" && connection.protocol !== null && connection.protocol < dictationMinimumProtocolVersion) throw new DictationServiceError("kernelOutdated", "Dictation Settings requires machine protocol 603 or newer.")
    try {
      return await work(dictationCalls((request, options) => active.send(request, options)))
    } catch (error) {
      if (error instanceof DictationServiceError && error.failure === "kernelUnreachable" && links.get(kernelId) === active) {
        links.delete(kernelId)
        void active.close().catch(() => {})
      }
      throw error
    }
  }
  return {
    problems,
    setProblem: (target, message) => problems.update(current => ({ ...current, [target]: message })),
    setService: (kernelId, service) => use(kernelId, async calls => { const status = await calls.setService(service); problems.update(() => ({})); return status }),
    setLanguages: (kernelId, languages, autoDetect) => use(kernelId, async calls => { const status = await calls.setLanguages(languages, autoDetect); problems.update(() => ({})); return status }),
    saveKey: (kernelId, vaultKey, value) => use(kernelId, calls => calls.saveKey(vaultKey, value)),
    status: kernelId => use(kernelId, calls => calls.status()),
    downloadModel: kernelId => use(kernelId, calls => calls.downloadModel()),
    downloadBetterModel: (kernelId, mobileData) => use(kernelId, calls => calls.downloadBetterModel(mobileData)),
    useBetterModel: (kernelId, on) => use(kernelId, calls => calls.useBetterModel(on)),
    transcribe: (kernelId, pcm, context) => use(kernelId, calls => calls.transcribe(pcm, context)),
    async close() {
      closed = true
      await Promise.all([...links.values()].map(link => link.close().catch(() => {})))
      links.clear()
    },
  }
}

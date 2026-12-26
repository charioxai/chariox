// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The person's choice of the agent's voice on a machine, and what a live voice would find there now.
import { useEffect, useState } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { callHistoryRequest, readPhoneHistoryResponse } from "@chariox/terminal-domain/phone"
import { reportUiError } from "../ui-error.js"

/** `auto`: a live voice when its key is saved; `off`: always step by step, with the machine's own voice. */
export interface LiveVoiceChoice {
  readonly mode: "auto" | "off"
  readonly provider: string | null
  readonly voice: string | null
}

export interface LiveVoiceStatus {
  /** Null on a machine that does not report the choice. */
  readonly choice: LiveVoiceChoice | null
  /** The key of the live voice's service, as the machine looks for it when a call starts. */
  readonly key: "saved" | "missing" | "locked"
  /** That service's name. */
  readonly service: string
}

type Asks = Pick<Navigator, "requestKernel">
type VoiceReply = { readonly Voice?: { readonly result?: { readonly status?: { readonly live_voice?: unknown }; readonly providers?: unknown } } }

const ask = async (navigator: Asks, kernelId: KernelId, command: Record<string, unknown>) =>
  (await navigator.requestKernel(kernelId, { Voice: { command } }) as VoiceReply).Voice?.result

function choiceOf(value: unknown): LiveVoiceChoice | null {
  const choice = value as Partial<Record<keyof LiveVoiceChoice, unknown>> | null | undefined
  if (choice?.mode !== "auto" && choice?.mode !== "off") return null
  return {
    mode: choice.mode,
    provider: typeof choice.provider === "string" ? choice.provider : null,
    voice: typeof choice.voice === "string" ? choice.voice : null,
  }
}

function liveServicesOf(providers: unknown): readonly { readonly id: string; readonly name: string; readonly keyed: boolean }[] {
  if (!Array.isArray(providers)) return []
  return (providers as { id?: unknown; display_name?: unknown; capabilities?: unknown; configured?: unknown }[]).flatMap(({ id, display_name, capabilities, configured }) =>
    typeof id === "string" && Array.isArray(capabilities) && capabilities.includes("duplex")
      ? [{ id, name: typeof display_name === "string" ? display_name : id, keyed: configured === true }]
      : [])
}

export async function readLiveVoice(navigator: Asks, kernelId: KernelId): Promise<LiveVoiceStatus> {
  const [status, capabilities] = await Promise.all([
    ask(navigator, kernelId, { op: "status" }),
    ask(navigator, kernelId, { op: "capabilities" }),
  ])
  const choice = choiceOf(status?.status?.live_voice), services = liveServicesOf(capabilities?.providers)
  // As the machine picks: the chosen service, or with none chosen the first one whose key is saved.
  const service = choice?.provider ? services.find(entry => entry.id === choice.provider) : services.find(entry => entry.keyed) ?? services[0]
  const name = service?.name ?? "live voice"
  if (service?.keyed) return { choice, key: "saved", service: name }
  // A key in a locked Vault cannot be told from none; a Vault that nobody has set up yet holds none.
  const vault = (await navigator.requestKernel(kernelId, { GetCredentialVaultStatus: null }) as { CredentialVaultStatus?: { status?: { unlocked?: boolean; path?: string; awaiting_passphrase?: boolean } } }).CredentialVaultStatus?.status
  return { choice, key: vault?.unlocked === false && vault.path !== "" && vault.awaiting_passphrase !== true ? "locked" : "missing", service: name }
}

/** Sends the choice; answers what the machine keeps now. */
export async function saveLiveVoice(navigator: Asks, kernelId: KernelId, { mode, provider, voice }: LiveVoiceChoice): Promise<LiveVoiceChoice> {
  const kept = choiceOf((await ask(navigator, kernelId, { op: "set_live_voice", live_voice: { mode, provider, voice } }))?.status?.live_voice)
  if (!kept) throw new Error("The machine did not confirm the voice.")
  return kept
}

/** Why the live voice did not talk in the last call of the agent, in the machine's words; null when it did or was not tried. */
export function useLastLiveCallFailure(navigator: Asks, kernelId: KernelId, openCalls: number): string | null {
  const [failure, setFailure] = useState<string | null>(null)
  useEffect(() => {
    let current = true
    void navigator.requestKernel(kernelId, callHistoryRequest(20)).then(response => {
      const last = readPhoneHistoryResponse(response)
        .filter(call => call.handler.kind === "agent" && call.answered_at_ms !== undefined)
        .reduce<{ readonly started_at_ms: number; readonly voice_fallback?: string } | null>((newest, call) => newest && newest.started_at_ms >= call.started_at_ms ? newest : call, null)
      // Other words say what was missing before the call (a key, the open Vault); the row knows that for now.
      const reason = last?.voice_fallback
      if (current) setFailure(reason?.startsWith("Live voice ") ? reason : null)
    }).catch((error: unknown) => { if (current) reportUiError("call.history", error) })
    return () => { current = false }
  }, [navigator, kernelId, openCalls])
  return failure
}

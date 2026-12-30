// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Designated Call Agent settings hook:
// Watches the phone kernel's `calls` resource feed (`policy.call_agent` + `call_agent` status)
// alongside the kernel's provider catalog & accounts (`navigator.launch`), and saves updates via
// `CallCommand::SetPolicy` while preserving all other call policy fields.
import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react"
import {
  deviceLockResource,
  launchOf,
  modelIdForBackend,
  plainFailureText,
  phoneStatusResource,
  providerAccountOptionLabel,
  providerAccountProfilesForProvider,
  providerCatalogBackendOptions,
  providerCatalogModelOptions,
  providerFamilyName,
  type CallAgentAvailability,
  type CallAgentConfig,
  type CallDefaultSystemPrompt,
  type KernelId,
  type Navigator,
  type PhoneStatus,
} from "@chariox/terminal-domain"
import { callSetPolicyRequest, readPhoneStatusResponse } from "@chariox/terminal-domain/phone"
import { useProviderRegistry } from "../use-provider-registry.js"
import { useOptionalDataStore } from "./data-context.js"
import { useAction } from "./use-action.js"
import { useOptionalResource } from "./use-resource.js"

export interface CallAgentOption {
  readonly id: string
  readonly label: string
}

export interface CallAgentSettingsModel {
  readonly loaded: boolean
  readonly voiceCapable: boolean
  readonly callAgent: CallAgentConfig | null
  readonly availability: CallAgentAvailability | null
  readonly defaultSystemPrompt?: CallDefaultSystemPrompt | null | undefined
  readonly agentPromptAdditions?: Readonly<Record<string, string>> | undefined
  readonly agentPromptTargets?: readonly CallAgentOption[] | undefined
  readonly providers: readonly CallAgentOption[]
  readonly modelsFor: (provider: string) => readonly CallAgentOption[]
  readonly accountsFor: (provider: string) => readonly CallAgentOption[]
  /** How many calls run now; a change means that a call began or ended. */
  readonly openCalls?: number | undefined
  readonly busy: boolean
  readonly error: string | null
  readonly clearError: () => void
  readonly save: (
    next: CallAgentConfig | null,
    agentPromptAdditions?: Readonly<Record<string, string>>,
  ) => Promise<boolean>
}

function cleanCallAgentForWire(next: CallAgentConfig | null): CallAgentConfig | null {
  if (!next) return null
  const { system_prompt_additions, ...rest } = next
  const trimmed = system_prompt_additions?.trim()
  return trimmed ? { ...rest, system_prompt_additions: trimmed } : rest
}

function cleanAgentPromptAdditions(
  map: Readonly<Record<string, string>>,
): Readonly<Record<string, string>> {
  const cleaned: Record<string, string> = {}
  for (const [agentId, raw] of Object.entries(map)) {
    const id = agentId.trim()
    const trimmed = raw.trim()
    if (id && trimmed) cleaned[id] = trimmed
  }
  return cleaned
}

export function useCallAgentSettings(
  navigator: Pick<Navigator, "launch" | "watchKernelResource" | "requestKernel">,
  kernelId: KernelId | null,
  agents: readonly CallAgentOption[] = [],
): CallAgentSettingsModel {
  const launch = useSyncExternalStore(
    navigator.launch.subscribe,
    () => (kernelId ? launchOf(navigator.launch.get(), kernelId) : null),
  )
  const providerRegistry = useProviderRegistry()
  const store = useOptionalDataStore()
  const [retired, setRetired] = useState(false)
  const [retireEpoch, setRetireEpoch] = useState(0)
  useEffect(() => {
    setRetired(false)
    if (!store) return
    const stopRetired = store.onRetired(() => {
      const signedOut = typeof store.principal === "function" ? store.principal() === null : true
      setRetired(signedOut)
      setRetireEpoch(n => n + 1)
      setFallback({ kernel: activeKernelRef.current, status: null, loaded: false })
    })
    const stopSettled = store.onSettledAfterRetirement(() => setRetired(false))
    return () => { stopRetired(); stopSettled() }
  }, [store])
  const lockView = useOptionalResource(deviceLockResource, kernelId, undefined)
  const deviceLocked = lockView.state === "data" && lockView.data.enforced_for_client && (lockView.data.locked || lockView.data.chariox_locked)
  const hideData = retired || deviceLocked
  const storeView = useOptionalResource(phoneStatusResource, hideData ? null : kernelId, undefined)
  const [fallback, setFallback] = useState<{ readonly kernel: KernelId | null; readonly status: PhoneStatus | null; readonly loaded: boolean }>(() => ({
    kernel: kernelId,
    status: null,
    loaded: false,
  }))
  const [error, setError] = useState<string | null>(null)
  const activeKernelRef = useRef(kernelId)
  activeKernelRef.current = kernelId
  const mountedRef = useRef(true)

  const status: PhoneStatus | null = hideData
    ? null
    : storeView.state === "data"
      ? storeView.data
      : fallback.kernel === kernelId
        ? fallback.status
        : null
  const loaded = !hideData && (storeView.state === "data" || (fallback.kernel === kernelId && fallback.loaded))

  useEffect(() => {
    mountedRef.current = true
    return () => { mountedRef.current = false }
  }, [])

  useEffect(() => {
    setError(null)
    if (!kernelId || retired) {
      setFallback({ kernel: kernelId, status: null, loaded: false })
      return
    }
    return navigator.watchKernelResource(kernelId, phoneStatusResource, undefined, {}, next => {
      if (store) store.put(phoneStatusResource, kernelId, undefined, next)
      setFallback({ kernel: kernelId, status: next, loaded: true })
    })
  }, [navigator, kernelId, store, retired, retireEpoch])

  const catalog = launch?.catalog?.catalog ?? null
  const accounts = launch?.catalog?.accounts ?? null

  const providers = useMemo<readonly CallAgentOption[]>(() => {
    void providerRegistry
    const ids = providerCatalogBackendOptions(catalog)
    return ids.map(id => ({ id, label: providerFamilyName(id) }))
  }, [catalog, providerRegistry])

  const modelsFor = useMemo(() => {
    void providerRegistry
    return (provider: string): readonly CallAgentOption[] => {
      if (!provider) return []
      return providerCatalogModelOptions(catalog, provider).map(model => ({
        id: modelIdForBackend(model.id, provider),
        label: model.label,
      }))
    }
  }, [catalog, providerRegistry])

  const accountsFor = useMemo(() => {
    return (provider: string): readonly CallAgentOption[] => {
      if (!provider || !accounts) return []
      return providerAccountProfilesForProvider(provider, accounts).map((profile, index) => {
        const generated = /^(Copied|Linked) account [a-f0-9]{8}$/i.test(profile.label)
        const label = generated ? profile.identity_summary?.trim() || `${providerFamilyName(provider)} account ${index + 1}` : profile.label
        return { id: profile.profile_id, label: providerAccountOptionLabel({ ...profile, label }) }
      })
    }
  }, [accounts])

  const callAgent: CallAgentConfig | null = status?.call_agent
    ? {
      ...(status.policy?.call_agent?.provider === status.call_agent.provider ? status.policy.call_agent : {}),
      provider: status.call_agent.provider,
      model: status.call_agent.model,
      account_id: status.call_agent.account_id,
    }
    : (status?.policy?.call_agent ?? null)

  const availability: CallAgentAvailability | null = status?.call_agent?.availability ?? null
  const defaultSystemPrompt = status?.default_system_prompt ?? null
  const agentPromptAdditions = useMemo<Readonly<Record<string, string>>>(
    () => status?.policy?.agent_prompt_additions ?? {},
    [status?.policy?.agent_prompt_additions],
  )
  const agentPromptTargets = useMemo<readonly CallAgentOption[]>(() => {
    const seen = new Set<string>()
    const merged: CallAgentOption[] = []
    for (const agent of agents) {
      if (!agent.id.trim() || seen.has(agent.id)) continue
      seen.add(agent.id)
      merged.push(agent)
    }
    for (const id of Object.keys(agentPromptAdditions)) {
      if (!id.trim() || seen.has(id)) continue
      seen.add(id)
      merged.push({ id, label: id })
    }
    return merged
  }, [agents, agentPromptAdditions])

  const saveAction = useAction(
    "phone.call-agent.save",
    async (next: CallAgentConfig | null, nextAgentPromptAdditions?: Readonly<Record<string, string>>) => {
      const targetKernel = kernelId
      if (!targetKernel) throw new Error("Connect the phone to choose a call agent.")
      setError(null)
      try {
        const basePolicy: Record<string, unknown> = { ...(status?.policy ?? {}) }
        if (nextAgentPromptAdditions !== undefined) {
          const cleaned = cleanAgentPromptAdditions(nextAgentPromptAdditions)
          if (Object.keys(cleaned).length > 0) basePolicy.agent_prompt_additions = cleaned
          else delete basePolicy.agent_prompt_additions
        }
        const response = await navigator.requestKernel(
          targetKernel,
          callSetPolicyRequest({ ...basePolicy, call_agent: cleanCallAgentForWire(next) }),
        )
        const confirmed = readPhoneStatusResponse(response)
        // A newer feed update or a switch to another phone wins over a late reply.
        if (mountedRef.current && activeKernelRef.current === targetKernel) {
          if (store) {
            const current = store.view(phoneStatusResource, targetKernel, undefined)
            if (current.state !== "data" || current.data === status) {
              store.put(phoneStatusResource, targetKernel, undefined, confirmed)
            }
          }
          setFallback(current => (current.kernel === targetKernel && current.status === status ? { kernel: targetKernel, status: confirmed, loaded: true } : current))
        }
      } catch (err) {
        if (mountedRef.current && activeKernelRef.current === targetKernel) {
          const message = plainFailureText(err, "The call agent setting could not be saved. Try again.")
          setError(message.replace(/\bkernel\b/gi, "phone"))
        }
        throw err
      }
    },
  )

  return {
    loaded,
    voiceCapable: status?.voice_capable === true,
    callAgent,
    availability,
    defaultSystemPrompt,
    agentPromptAdditions,
    agentPromptTargets,
    providers,
    modelsFor,
    accountsFor,
    openCalls: status?.open_calls.length ?? 0,
    busy: saveAction.busy,
    error,
    clearError: () => setError(null),
    save: saveAction.run,
  }
}

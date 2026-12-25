// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef, useState, useSyncExternalStore } from "react"
import {
  AgentLeftRoom,
  isKernelAwayMessage,
  kernelEntrySupportsServiceTier,
  launchOf,
  recognizedBackendProviderId,
  type AgentRef,
  type KernelLaunch,
  type Navigator,
  type PromptAgentConfiguration,
} from "@chariox/terminal-domain"
import { reportBackgroundReadError } from "../ui-error.js"
import { pollDone, pollWhileVisible } from "../visible-poll.js"

export interface AgentConfigurationState {
  readonly config: PromptAgentConfiguration | null
  readonly launch: KernelLaunch
  readonly supportsServiceTier: boolean
  readonly readFailed: boolean
}

/**
 * Reads and keeps one agent's prompt configuration in step with the kernel.
 * When `given` is supplied (for a read-only sub-agent from the kernel's tree), it is shown as-is and nothing is read.
 */
export function useAgentConfiguration(
  navigator: Navigator,
  agent: AgentRef,
  enabled = true,
  given?: PromptAgentConfiguration,
): AgentConfigurationState {
  const [readFailed, setReadFailed] = useState(false)
  const [resolved, setResolved] = useState<{ readonly key: string; readonly config: PromptAgentConfiguration } | null>(null)
  const key = JSON.stringify([agent.kernelId, agent.sessionId, agent.agentId])
  const launch = useSyncExternalStore(
    navigator.launch.subscribe,
    () => launchOf(navigator.launch.get(), agent.kernelId),
  )
  const supportsServiceTier = useSyncExternalStore(
    navigator.kernels.subscribe,
    () => kernelEntrySupportsServiceTier(navigator.kernels.get().byId[agent.kernelId]),
  )
  const agentKey = JSON.stringify([agent.sessionId, agent.agentId])
  const reported = given ?? (enabled
    ? navigator.prompts.configurationSnapshot(agent)
      ?? launch.agentConfigurations?.[agentKey]
      ?? (resolved?.key === key ? resolved.config : null)
    : null)
  // A setting the person chose shows at once, here and in every other view of this agent, until the kernel's answer settles it (UI-OPTIMISTIC-01).
  useSyncExternalStore(navigator.prompts.pendingSettings.subscribe, () => navigator.prompts.pendingSettings.get().get?.(key))
  useSyncExternalStore(navigator.prompts.afterTurn.subscribe, () => navigator.prompts.afterTurn.get().get?.(key))
  const config = reported && !given ? navigator.prompts.withPendingSettings(agent, reported) : reported
  const revision = useSyncExternalStore(
    navigator.prompts.configurationChanges.subscribe,
    () => {
      const current = navigator.prompts.configurationChanges.get()
      return current?.kernelId === agent.kernelId && current.sessionId === agent.sessionId && (!current.agentId || current.agentId === agent.agentId)
        ? current
        : null
    },
  )
  const reads = useRef(0)

  useEffect(() => {
    setReadFailed(false)
  }, [navigator, agent.kernelId, agent.sessionId, agent.agentId])

  useEffect(() => {
    if (enabled) navigator.warmLaunch(agent.kernelId)
  }, [navigator, agent.kernelId, enabled])

  useEffect(() => {
    if (!enabled) return
    const request = ++reads.current
    let attempts = 0
    // A failed background read leaves the last known configuration visible and is read again with growing pauses, only while the tab is shown.
    const stop = pollWhileVisible(async () => {
      const force = revision !== null || attempts++ > 0
      try {
        const value = await navigator.prompts.configuration(agent, force)
        if (request === reads.current) {
          setResolved({ key, config: value })
          setReadFailed(false)
        }
        return pollDone
      } catch (error) {
        if (request !== reads.current) return pollDone
        setReadFailed(true)
        if (error instanceof AgentLeftRoom) return pollDone
        if (!isKernelAwayMessage(error instanceof Error ? error.message : String(error))) {
          reportBackgroundReadError("agent-settings.read", error)
        }
        throw error
      }
    }, { intervalMs: 5000 })
    return () => {
      reads.current++
      stop()
    }
  }, [navigator, agent.kernelId, agent.sessionId, agent.agentId, revision, enabled])

  useEffect(() => {
    if (!enabled || !config) return
    const named = recognizedBackendProviderId(config.provider) !== null
    if (config.workerKernelId) {
      navigator.warmLaunch(agent.kernelId, { provider: "", account: "", workerKernelId: config.workerKernelId })
    }
    navigator.warmLaunch(
      agent.kernelId,
      { provider: named ? config.provider : "", account: config.accountProfile, ...(config.workerKernelId ? { workerKernelId: config.workerKernelId } : {}) },
      config.workspaceId,
    )
    navigator.rememberAgentConfiguration(agent, config)
  }, [navigator, agent.kernelId, agentKey, config, enabled])

  return { config, launch, supportsServiceTier, readFailed }
}

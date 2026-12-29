// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What an agent's pane says when the kernel did not take a setting: drawn with the agent's first refusal, so its code loads then (or with the
// idle prefetch) and not with the first paint (agent-settings.tsx keeps the store read that decides it).
import { memo, useSyncExternalStore } from "react"
import { formatBackendProviderLabel, formatServiceTierLabel, launchOf, modelDisplayName, providerAccountProfilesForProvider, recognizedBackendProviderId, type AgentRef, type Navigator, type PendingSettingField } from "@chariox/terminal-domain"
import { Icon } from "./icon.js"
import { useProviderRegistry } from "./use-provider-registry.js"

const refusedNames: Record<Exclude<PendingSettingField, "hidden" | "deleted" | "queue" | "move">, string> = { provider: "provider", accountProfile: "account", model: "model", effort: "variant", serviceTier: "speed", mode: "mode", permission: "permissions", worktree: "worktree", workspaceId: "workspace" }

export type SettingRefusalEntry = ReturnType<Navigator["prompts"]["settingRefusals"]["get"]>[number]

export const SettingRefusalNotice = memo(function SettingRefusalNotice({ navigator, agent, refusal }: { readonly navigator: Navigator; readonly agent: AgentRef; readonly refusal: SettingRefusalEntry }) {
  useProviderRegistry()
  const launch = useSyncExternalStore(
    navigator.launch.subscribe,
    () => (refusal.field === "accountProfile" ? launchOf(navigator.launch.get(), agent.kernelId) : null),
  )
  const moveMachineName = useSyncExternalStore(
    navigator.kernels.subscribe,
    () => (refusal.field === "move" ? navigator.kernels.get().byId[refusal.stays || agent.kernelId]?.name ?? "its machine" : null),
  )
  // A refused Unhide is said in the Room panel's Hidden row: this pane is not on screen.
  if (refusal.field === "queue" && refusal.stays === "deferred") return <div className="ap-info"><div className="ap-queue-notice" role="status" data-queue-deferred="true"><Icon name="warning" /><p>Queued; it will be delivered after the current step.</p></div></div>
  if (refusal.field === "queue" && refusal.stays === "waiting") return <div className="ap-queue-notice" role="status" data-queue-waiting="true"><p>The other machine has not confirmed the queued message yet. It still waits and goes out by itself.</p></div>
  if (refusal.field === "queue") return <div className="ap-error-final" role="alert" data-setting-refusal="queue"><p>{refusal.stays === "cancel" ? "Couldn’t remove this prompt from the queue; it stays queued." : refusal.stays === "steer" ? "Delivery is not confirmed. Check this prompt in the queue before sending it again." : "Couldn’t change this queued prompt; it stays as it was."}</p></div>
  if (refusal.field === "move") return <div className="ap-error-final" role="alert" data-setting-refusal="move"><p>{refusal.stays === "held" ? "Couldn’t cancel the move; it goes on." : `Couldn’t move this agent; it stays on ${moveMachineName ?? "its machine"}.`}</p></div>
  if (refusal.field === "deleted") return <div className="ap-error-final" role="alert" data-setting-refusal="deleted"><p>Couldn’t delete this agent; it stays in the Room.</p></div>
  if (refusal.field === "hidden") return refusal.stays === "false" ? <div className="ap-error-final" role="alert" data-setting-refusal="hidden"><p>Couldn’t hide this agent; it stays in view.</p></div> : null
  const stays = refusal.field === "provider" ? (recognizedBackendProviderId(refusal.stays) ? formatBackendProviderLabel(refusal.stays) : refusal.stays || "No provider selected")
    : refusal.field === "model" ? modelDisplayName(refusal.stays)
    : refusal.field === "permission" ? refusal.stays === "yolo" ? "Full access" : "Ask first"
    : refusal.field === "effort" ? refusal.stays || "None"
    : refusal.field === "serviceTier" ? formatServiceTierLabel([], refusal.stays)
    : refusal.field === "accountProfile" ? (() => {
      const profiles = providerAccountProfilesForProvider(navigator.prompts.configurationSnapshot(agent)?.provider ?? "", launch?.catalog?.accounts ?? undefined)
      const profile = profiles.find(item => item.profile_id === refusal.stays) ?? (refusal.stays === "default" ? profiles.find(item => item.is_default) : undefined)
      return profile?.label.trim() || (!refusal.stays || refusal.stays === "default" ? "Default" : refusal.stays)
    })()
    : refusal.stays
  return <div className="ap-error-final" role="alert" data-setting-refusal={refusal.field}><p>{`Couldn’t switch the ${refusedNames[refusal.field]}; it stays on ${stays}.`}</p></div>
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Notification center's own reads and actions on the Inbox (loaded with the window): which machines' Inboxes are not confirmed
// current yet, and the per-App delivery rules. The shell's Inbox (banners, badges, card state) is `use-person-inbox.ts`.
import { useCallback, useMemo, useSyncExternalStore } from "react"
import {
  BUILTIN_MESSAGES_APP_ID,
  BUILTIN_PHONE_APP_ID,
  personInboxResource,
  type AppNotificationRule,
  type AppNotificationRuleEntry,
  type KernelId,
  type Navigator,
  type OutlineKernel,
  type PersonInbox,
  type PersonInboxDelivery,
} from "@chariox/terminal-domain"
import { defaultAppNotificationRule, setAppNotificationRuleRequest } from "@chariox/terminal-domain/app-notification-rules"

import { useOptionalDataStore, type ActionFailureNotifier } from "./data-context.js"
import { useOptimisticMultiResourceAction } from "./use-action.js"
import { useOptionalHolders } from "./use-resource.js"

export interface KernelAppRuleRow {
  readonly appId: string
  readonly displayName: string
  readonly rule: AppNotificationRule
  readonly kernelIds: readonly KernelId[]
}

const noopSubscribe = () => () => {}

/** The listed machines whose Inbox this page has not confirmed current: one not connected now, or one whose feed has not answered
 * since the page opened. Until it answers, nobody can say nothing of it needs the person (row 1214). */
export function useUnconfirmedInboxes(kernels: readonly OutlineKernel[]): readonly OutlineKernel[] {
  const store = useOptionalDataStore()
  const ids = useCallback(() => kernels.filter(kernel => {
    if (!kernel.availability.listed) return false
    if (kernel.connectivity.state !== "connected") return true
    const view = store?.view(personInboxResource, kernel.id, undefined)
    return view?.state !== "data" || !view.fresh
  }).map(kernel => kernel.id).join("\n"), [store, kernels])
  const unconfirmed = useSyncExternalStore(store ? store.subscribe : noopSubscribe, ids, ids)
  return useMemo(() => kernels.filter(kernel => unconfirmed.split("\n").includes(kernel.id)), [kernels, unconfirmed])
}

/** Merged per-App notification delivery rules across listed machines (or one selected machine filter). */
export function usePersonInboxAppRules(kernels: readonly OutlineKernel[], machineFilter: KernelId | "all" = "all"): readonly KernelAppRuleRow[] {
  const holders = useOptionalHolders(personInboxResource)
  return useMemo(() => {
    const listed = kernels.filter(k => (k.availability.listed || k.connectivity.state === "connected") && (machineFilter === "all" || k.id === machineFilter))
    const byKernel = new Map<KernelId, PersonInbox>()
    for (const holder of holders) if (holder.kernel !== null) byKernel.set(holder.kernel, holder.data)
    const rows = new Map<string, { displayName: string; rule: AppNotificationRule; kernelIds: KernelId[] }>()
    const connectedIds = listed.map(k => k.id)
    for (const kernel of listed) {
      const rules = byKernel.get(kernel.id)?.appRules ?? []
      for (const entry of rules) {
        const existing = rows.get(entry.appId)
        if (!existing) {
          rows.set(entry.appId, { displayName: entry.displayName, rule: entry.rule, kernelIds: [kernel.id] })
        } else {
          if (!existing.kernelIds.includes(kernel.id)) existing.kernelIds.push(kernel.id)
        }
      }
    }
    // Always surface built-in Phone and Messages rules when at least one listed machine exists.
    if (connectedIds.length > 0) {
      for (const builtin of [
        { appId: BUILTIN_PHONE_APP_ID, displayName: "Phone" },
        { appId: BUILTIN_MESSAGES_APP_ID, displayName: "Messages" },
      ]) {
        if (!rows.has(builtin.appId)) {
          rows.set(builtin.appId, {
            displayName: builtin.displayName,
            rule: defaultAppNotificationRule(builtin.appId),
            kernelIds: [...connectedIds],
          })
        }
      }
    }
    const rank = (appId: string) => appId === BUILTIN_PHONE_APP_ID ? 0 : appId === BUILTIN_MESSAGES_APP_ID ? 1 : appId === "com.chariox.mail" ? 2 : 3
    return [...rows.entries()]
      .map(([appId, row]) => ({ appId, displayName: row.displayName, rule: row.rule, kernelIds: row.kernelIds }))
      .sort((a, b) => rank(a.appId) - rank(b.appId) || a.displayName.localeCompare(b.displayName) || a.appId.localeCompare(b.appId))
  }, [holders, kernels, machineFilter])
}

/** Summarises kernel readiness for Settings > Notifications > Apps without exposing connectivity branches in the view. */
export function notificationAppKernelsSummary(kernels: readonly OutlineKernel[]): {
  readonly activeIds: readonly KernelId[]
  readonly hasWaitingMachine: boolean
  readonly hasConnectedMachine: boolean
  readonly hasOutdatedMachine: boolean
} {
  const activeIds = kernels.filter(k => k.availability.listed || k.connectivity.state === "connected").map(k => k.id)
  const hasWaitingMachine = kernels.some(k => k.connectivity.state === "connecting" || k.connectivity.state === "reconnecting" || k.connectivity.state === "unknown")
  const hasConnectedMachine = activeIds.length > 0
  const hasOutdatedMachine = kernels.some(k => k.connectivity.state === "needs-update")
  return { activeIds, hasWaitingMachine, hasConnectedMachine, hasOutdatedMachine }
}

/** Updates one App's durable notification delivery rule across target machines optimistically. */
export function useSetAppNotificationRule(navigator: Navigator, notify?: ActionFailureNotifier) {
  const updateKernel = useOptimisticMultiResourceAction<PersonInbox, undefined, [KernelId, string, string, AppNotificationRule]>("inbox.app-rule", {
    resource: personInboxResource,
    target: kernelId => ({ kernel: kernelId, params: undefined }),
    itemKey: (_kernelId, appId) => `app-rule:${appId}`,
    predict: (previous, _kernelId, appId, displayName, rule) => {
      if (!previous) return undefined
      const exists = previous.appRules.some(entry => entry.appId === appId)
      const nextRules: readonly AppNotificationRuleEntry[] = exists
        ? previous.appRules.map(entry => entry.appId === appId ? { ...entry, rule } : entry)
        : [...previous.appRules, { appId, displayName, rule }]
      const nextCards = rule === "off"
        ? previous.cards.filter(card => !(card.kind === "notice" && card.origin.kind === "app" && card.origin.appId === appId))
        : previous.cards.map(card => {
            if (card.kind === "notice" && card.origin.kind === "app" && card.origin.appId === appId) {
              const delivery: PersonInboxDelivery = !card.notice.read && card.snoozedUntilMs === null && rule === "banner_and_sound" ? "banner_and_sound" : "center_only"
              return { ...card, delivery }
            }
            return card
          })
      return { ...previous, appRules: nextRules, cards: nextCards }
    },
    send: async (kernelId, appId, _displayName, rule) => {
      const response = await navigator.requestKernel(kernelId, setAppNotificationRuleRequest(appId, rule))
      if (!response || typeof response !== "object" || !("PersonInbox" in response)) throw new Error("The machine did not confirm the App notification rule.")
      return (response as { PersonInbox: PersonInbox }).PersonInbox
    },
    failureMessage: "Couldn’t save App notification setting",
    failureDetails: (_previous, kernelId) => ({ machineName: navigator.kernels?.get().byId[kernelId]?.name }),
    ...(notify ? { notify } : {}),
  })
  return useMemo(() => ({
    run: async (kernelIds: readonly KernelId[], appId: string, displayName: string, rule: AppNotificationRule): Promise<boolean> => {
      const results = await Promise.all(kernelIds.map(kernelId => updateKernel.run(kernelId, appId, displayName, rule)))
      return results.every(Boolean)
    },
  }), [updateKernel])
}

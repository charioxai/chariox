// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The top notification banner (Row 1226): its rules, wording, queue and view are a chunk a cold load does not carry. The shell's idle
// prefetch or the first Inbox change after a machine's Inbox loaded starts it; until it is in, each Inbox change waits here in order and
// the chunk's host replays them, so a card that arrives while the chunk loads still gets its banner.
import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react"
import { deviceLockResource, type ClientStorage, type KernelId } from "@chariox/terminal-domain"
import type { NotificationDeliveryPreferences } from "@chariox/terminal-os-model"
import { useNotificationPreferences } from "./data/use-notification-preferences.js"
import type { InboxEntry } from "./data/use-person-inbox.js"
import { useHolders } from "./data/use-resource.js"
import { deferredChunk } from "./deferred-chunk.js"
import { retainActiveTalkAudioChannel } from "./talk-audio-state.js"
import type { BannerCall, BannerUnlock } from "./notification-banner-state.js"

type NotificationBanners = typeof import("./notification-banner.js")
export type InboxSnapshot = { readonly entries: readonly InboxEntry[]; readonly loadedKernels: ReadonlySet<KernelId>; readonly doNotDisturb: boolean; readonly quietKernels: ReadonlySet<KernelId>; readonly preferences?: NotificationDeliveryPreferences; readonly call?: BannerCall; readonly hidden?: boolean; readonly unlocked?: BannerUnlock | null }

let injected: (() => Promise<NotificationBanners>) | null = null
const notificationBanners = deferredChunk("notification-banner.load", () => (injected ?? (() => import("./notification-banner.js")))())
export const loadNotificationBanners = notificationBanners.load

export function setNotificationBannerImportForTests(load: (() => Promise<NotificationBanners>) | null): void { injected = load }

/** How long a call may settle: the word that it was answered or is over follows its card at once. Without it no notice waits any longer. */
export const CALL_SETTLES_MS = 3_000

/** What the calls mean for the banners: `ringing` while a call card is up, `open` as the list of calls has it. */
export function useBannerCall(ringing: boolean, open: "rings" | "runs" | null): BannerCall {
  const settles = !ringing && open === "rings"
  const [late, setLate] = useState(false)
  useEffect(() => {
    if (!settles) return
    const timer = window.setTimeout(() => setLate(true), CALL_SETTLES_MS)
    return () => { window.clearTimeout(timer); setLate(false) }
  }, [settles])
  return ringing ? "rings" : !settles ? open : late ? null : "settles"
}

/**
 * The banner host once its chunk is in, with the Inbox changes it replays first; null while the chunk loads. Do Not Disturb comes from the
 * eager lock state of every machine (the kernel sends it in every lock state, locked or not, and again on each change): `quietKernels` are
 * the machines in Do Not Disturb, whose cards raise no banner on any terminal, and `doNotDisturb` is this terminal's own device
 * (`deviceKernel`), which holds back every card's banner here. `lockedBy` is the machine whose lock screen covers this shell; the time of its
 * unlock is kept here because the unlock can come before the chunk.
 */
export function useNotificationBanners(entries: readonly InboxEntry[], loadedKernels: ReadonlySet<KernelId>, deviceKernel: KernelId | null, { call, hidden, lockedBy }: { readonly call: BannerCall; readonly hidden: boolean; readonly lockedBy: KernelId | null }, storage?: ClientStorage, principal: string | null = null) {
  const banners = useSyncExternalStore(notificationBanners.subscribe, notificationBanners.state, notificationBanners.state)
  const [preferences] = useNotificationPreferences(storage, principal)
  const locks = useHolders(deviceLockResource)
  const quietKey = locks.flatMap(holder => holder.kernel !== null && holder.data.do_not_disturb === true ? [holder.kernel] : []).sort().join("\n")
  const quietKernels = useMemo<ReadonlySet<KernelId>>(() => new Set(quietKey ? quietKey.split("\n") as KernelId[] : []), [quietKey])
  const doNotDisturb = deviceKernel !== null && quietKernels.has(deviceKernel)
  const waiting = useRef<InboxSnapshot[]>([])
  const unlocked = useRef<BannerUnlock | null>(null)
  const ready = typeof banners === "object"
  useEffect(() => retainActiveTalkAudioChannel(storage), [storage])
  useEffect(() => {
    if (lockedBy) return () => { unlocked.current = { kernel: lockedBy, atMs: Date.now() } }
  }, [lockedBy])
  useEffect(() => {
    if (ready) return
    if (waiting.current.at(-1)?.loadedKernels.size) void notificationBanners.load().catch(() => {})
    waiting.current.push({ entries, loadedKernels, doNotDisturb, quietKernels, preferences, call, hidden, unlocked: unlocked.current })
  }, [ready, entries, loadedKernels, doNotDisturb, quietKernels, preferences, call, hidden])
  return ready ? { Host: banners.NotificationBanners, waiting: waiting.current, doNotDisturb, quietKernels, preferences, unlocked } : null
}

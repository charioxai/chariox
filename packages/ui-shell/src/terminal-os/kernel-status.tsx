// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useMemo, useRef, useSyncExternalStore } from "react"
import { connectivityLabel, defaultKernel, kernelConnectivity, kernelEntrySupportsServiceTier, kernelIsListed, listedKernelIds, shownKernelIds, type KernelConnectivity, type KernelId, type KernelsState, type OutlineKernel, type Store } from "@chariox/terminal-domain"
import { createContext, useContext } from "react"

/** Plain-words phone connectivity status for transient reconnect, persistent offline, and restarted local session states. */
export interface PhoneConnectivityDisplay {
  readonly kind: "reconnecting" | "offline" | "restarted"
  readonly label: string
  readonly hint: string
}

export function phoneConnectivityState(connectivity: KernelConnectivity | null | undefined, thisPhone = false, networkOffline = !deviceOnline()): PhoneConnectivityDisplay | null {
  if (!connectivity) return null
  if (connectivity.state === "access-expired" && connectivity.issuer === "local") {
    return { kind: "restarted", label: "Restarted", hint: "Chariox was restarted. Open it again to go on." }
  }
  // Row 1478: losing this phone's own kernel (it restarted, or its page holds a stale local link) is not a network
  // problem; only a device that reports no network is told to check its connection.
  const ownKernel = thisPhone && !networkOffline
  if (connectivity.state === "reconnecting") return { kind: "reconnecting", label: "Reconnecting…", hint: ownKernel ? reconnectingThisPhone : "Reconnecting…" }
  if (connectivity.state === "offline" || connectivity.state === "unreachable") {
    return ownKernel
      ? { kind: "reconnecting", label: "Reconnecting…", hint: reconnectingThisPhone }
      : { kind: "offline", label: "Offline", hint: "Offline. Check connection." }
  }
  return null
}

/** Whether there are machines and none of them can be used now: each one is lost, reconnecting or was restarted. */
export function everyMachineAway(outline: readonly OutlineKernel[] | undefined): boolean {
  return outline !== undefined && outline.length > 0 && outline.every(kernel => phoneConnectivityState(kernel.connectivity) !== null)
}

/** Why a machine cannot be asked anything now, or `null` when it can be or may still answer. */
export function machineOutOfReach(kernel: OutlineKernel | undefined): "offline" | "unreachable" | "no-access" | null {
  switch (kernel?.connectivity.state) {
    case "offline": return "offline"
    case "unreachable": return "unreachable"
    case "access-expired": return "no-access"
    default: return null
  }
}

const reconnectingThisPhone = "Reconnecting to this phone…"

/** This device's own network state: the signal the kernel link reports as `networkOffline`. */
function deviceOnline(): boolean {
  return globalThis.navigator?.onLine !== false
}

/** Narrow signature of kernel roster, metadata, capabilities, and connectivity, ignoring heartbeat ticks. */
export function kernelRosterSignature(kernels: KernelsState): string {
  const parts: string[] = [
    kernels.order.join("\x1f"),
    listedKernelIds(kernels).join("\x1f"),
    shownKernelIds(kernels).join("\x1f"),
    defaultKernel(kernels) ?? "",
  ]
  for (const id of Object.keys(kernels.byId).sort()) {
    const entry = kernels.byId[id as KernelId]
    if (!entry) continue
    const conn = kernelConnectivity(entry)
    const connIssuer = conn.state === "access-expired" ? conn.issuer : ""
    const rawConn = entry.connectivity
    const rawIssuer = rawConn.state === "access-expired" ? rawConn.issuer : ""
    parts.push(
      `${id}\x1f${entry.name}\x1f${entry.machineId}\x1f${entry.machineName ?? ""}\x1f${kernelIsListed(entry) ? 1 : 0}\x1f${conn.state}\x1f${connIssuer}\x1f${rawConn.state}\x1f${rawIssuer}\x1f${connectivityLabel(conn)}\x1f${kernelEntrySupportsServiceTier(entry) ? 1 : 0}`,
    )
  }
  return parts.join("\x1e")
}

/** Subscribes to `navigator.kernels` only when kernel roster, names, capabilities, or connectivity change (ignoring heartbeat ticks). */
export function useKernelRoster(store: Pick<Store<KernelsState>, "get" | "subscribe">): KernelsState {
  const sig = useSyncExternalStore(store.subscribe, () => kernelRosterSignature(store.get()))
  return useMemo(() => { void sig; return store.get() }, [store, sig])
}

/** The machines that can no longer save (row 2135), from their own notice: they are connected and not well, so their dot is not the green one. */
export const NotSavingContext = createContext<ReadonlySet<string>>(new Set())

/** Connected machines whose UI surface registration was refused as older than this page; ReloadNotice and Software Update both read it. */
export const OlderMachineUpdateContext = createContext<ReadonlySet<string>>(new Set())

const noSubscription = () => () => {}

/** One kernel's connection, or null without one; draws again only when that connection changes. */
export function useKernelConnectivity(store: Pick<Store<KernelsState>, "get" | "subscribe">, id: KernelId | undefined): KernelConnectivity | null {
  const last = useRef<{ readonly signature: string; readonly value: KernelConnectivity | null }>({ signature: "", value: null })
  return useSyncExternalStore(id === undefined ? noSubscription : store.subscribe, () => {
    const entry = id === undefined ? undefined : store.get().byId[id]
    const value = entry ? kernelConnectivity(entry) : null
    const signature = kernelConnectivitySignature(value)
    if (signature !== last.current.signature) last.current = { signature, value }
    return last.current.value
  })
}

/** Resolves the selected machine's phone connectivity label (reconnecting or persistent offline) for the compact machine chip. */
export function machineChipPhoneStatus(kernels: KernelsState, id: string, thisPhone: string | null = null): PhoneConnectivityDisplay | null {
  const item = kernels.byId[id]
  const networkOffline = (item?.link?.state === "reconnecting" && item.link.networkOffline === true) || !deviceOnline()
  return phoneConnectivityState(item ? kernelConnectivity(item) : null, thisPhone === id, networkOffline)
}

/**
 * On phone, when no machine is currently selected (for example when the only machine has settled offline/unreachable),
 * keep an away machine in the top-bar machine chip slot so connectivity status stays inline in the bar with no floating box.
 */
export function phoneAwayFallbackKernel(outline: readonly OutlineKernel[], thisPhone: string | null): OutlineKernel | null {
  if (outline.some(kernel => kernel.connectivity.state === "access-expired" && kernel.connectivity.issuer === "local")) {
    return null
  }
  const reconnecting = outline.find(kernel => kernel.connectivity.state === "reconnecting")
  if (reconnecting) return reconnecting
  const lost = (kernel: OutlineKernel) => kernel.connectivity.state === "offline" || kernel.connectivity.state === "unreachable"
  if (thisPhone) {
    const ownLost = outline.find(kernel => kernel.id === thisPhone && lost(kernel))
    if (ownLost) return ownLost
  }
  return outline.find(lost) ?? null
}

/** Whether the phone top bar currently shows a connectivity/restart state that takes priority over transient top-bar notices. */
export function phoneTopBarConnectivityState(
  selected: OutlineKernel | null,
  outline: readonly OutlineKernel[] | undefined,
  thisPhone: string | null,
): PhoneConnectivityDisplay | null {
  if (outline?.some(kernel => kernel.connectivity.state === "access-expired" && kernel.connectivity.issuer === "local")) {
    return { kind: "restarted", label: "Restarted", hint: "Chariox was restarted. Open it again to go on." }
  }
  const kernel = selected ?? (outline ? phoneAwayFallbackKernel(outline, thisPhone) : null)
  return kernel ? phoneConnectivityState(kernel.connectivity, kernel.id === thisPhone) : null
}

/**
 * Every machine indicator renders the status already settled by the domain store. Only a link that was up and is being reopened spins;
 * an unconfirmed or still-connecting machine is grey (checking), never green, until connected. A machine certainly lost or
 * too old to open is red only in the Machines window, where it can be removed or updated; every other surface draws it settled grey. `busy` is for a thing in progress that is not a machine link (a machine starting, a copy running).
 */
export const KernelStatus = memo(function KernelStatus({ connectivity, name, busy = false, kernelId }: { readonly kernelId?: string; readonly connectivity: KernelConnectivity | null; readonly name?: string; readonly busy?: boolean }) {
  const status = connectivity ?? { state: "unknown" as const }
  const waiting = busy || status.state === "reconnecting"
  const steady = status.state === "connected"
  const notSaving = useContext(NotSavingContext).has(kernelId ?? "") && steady && !busy
  // Remembered or still opening: neither green nor red, and no spinner flash.
  const checking = status.state === "unknown" || status.state === "connecting"
  // A Cloud sign-in that ended is not a lost machine: its dot is the idle one, not the red one.
  const style = notSaving ? "waiting" : busy ? "connecting" : status.state === "reconnecting" ? "reconnecting" : checking ? "checking" : steady ? "reachable" : status.state === "access-expired" && status.issuer === "cloud" ? "signed-out" : "unreachable"
  const label = notSaving ? "can no longer save" : steady ? "reachable" : connectivityLabel(status)
  return <span className={`kernel-status-dot ${style}`} data-kernel-status={status.state} role="img" aria-label={name ? `Machine ${name} ${label}` : label}>
    {waiting ? <svg className="kernel-status-spin" viewBox="0 0 16 16" aria-hidden="true">{Array.from({ length: 8 }, (_, index) => <line key={index} x1="8" y1="1" x2="8" y2="4" transform={`rotate(${index * 45} 8 8)`} />)}</svg> : null}
  </span>
})

/** Resolves a list row's machine connectivity from its derived `kernelConnectivity`, falling back only for synthetic rows without one. */
export function rowConnectivity(row: { readonly connectivity?: KernelConnectivity | null; readonly unreachable: boolean }): KernelConnectivity | null {
  return row.connectivity !== undefined ? row.connectivity : (row.unreachable ? { state: "offline" } : { state: "connected", protocol: null })
}

/** Renders the central status dot for a kernel id from the store without views reading connection state. */
export const KernelStatusOf = memo(function KernelStatusOf({ kernels, id, name }: { readonly kernels: { readonly byId: Readonly<Record<string, { readonly connectivity: KernelConnectivity; readonly machinePresence?: KernelsState["byId"][string]["machinePresence"]; readonly link?: KernelsState["byId"][string]["link"]; readonly failedAttempts?: number } | undefined>> }; readonly id: string; readonly name?: string }) {
  const item = kernels.byId[id]
  const connectivity = item ? (item.machinePresence !== undefined ? kernelConnectivity({ connectivity: item.connectivity, machinePresence: item.machinePresence, link: item.link, failedAttempts: item.failedAttempts }) : item.connectivity) : null
  return <KernelStatus connectivity={connectivity} name={name} kernelId={id} />
})

/** Renders the central status dot for one outline machine without views reading connection state. */
export const OutlineKernelStatus = memo(function OutlineKernelStatus({ kernel }: { readonly kernel: Pick<OutlineKernel, "id" | "name" | "connectivity"> }) {
  return <KernelStatus connectivity={kernel.connectivity} name={kernel.name} kernelId={kernel.id} />
})

/** Primitive signature for KernelConnectivity so stores ignore healthy heartbeat churn that leaves connectivity unchanged. */
export function kernelConnectivitySignature(connectivity: KernelConnectivity | null): string {
  if (!connectivity) return ""
  switch (connectivity.state) {
    case "unknown":
    case "offline":
    case "connecting":
      return connectivity.state
    case "connected":
    case "needs-update":
      return `${connectivity.state}\0${connectivity.protocol ?? ""}`
    case "reconnecting":
      return `${connectivity.state}\0${connectivity.reason}\0${connectivity.since ?? ""}`
    case "unreachable":
      return `${connectivity.state}\0${connectivity.reason}`
    case "access-expired":
      return `${connectivity.state}\0${connectivity.issuer}`
  }
}

/** Shallow equality over the kernel-level fields of `OutlineKernel` (ignoring Room/Project/Agent/heartbeat churn) for phone bar and MachineChip stability. */
export function sameOutlineKernelChoices(prev: readonly OutlineKernel[], next: readonly OutlineKernel[]): boolean {
  if (prev === next) return true
  if (prev.length !== next.length) return false
  for (let i = 0; i < prev.length; i++) {
    const a = prev[i]!
    const b = next[i]!
    if (
      a.id !== b.id
      || a.name !== b.name
      || a.machineName !== b.machineName
      || Boolean(a.shared) !== Boolean(b.shared)
      || Boolean(a.stale) !== Boolean(b.stale)
      || (a.connectivity.state !== "connected" && a.lastSeenAt !== b.lastSeenAt)
      || a.machinePresence !== b.machinePresence
      || a.availability.machineUp !== b.availability.machineUp
      || a.availability.shown !== b.availability.shown
      || a.availability.listed !== b.availability.listed
      || a.roomList.state !== b.roomList.state
      || kernelConnectivitySignature(a.connectivity) !== kernelConnectivitySignature(b.connectivity)
    ) return false
  }
  return true
}

/** Subscribes selectively to one kernel's derived connectivity so heartbeats with unchanged connectivity do not re-render. */
export const LiveKernelStatus = memo(function LiveKernelStatus({ kernelsStore, id, name }: {
  readonly kernelsStore: { readonly subscribe: (fn: () => void) => () => void; readonly get: () => KernelsState }
  readonly id: string
  readonly name?: string
}) {
  const cached = useRef<{ sig: string; value: KernelConnectivity | null }>({ sig: "", value: null })
  const connectivity = useSyncExternalStore(kernelsStore.subscribe, () => {
    const item = kernelsStore.get().byId[id]
    const value = item ? (item.machinePresence !== undefined ? kernelConnectivity({ connectivity: item.connectivity, machinePresence: item.machinePresence, link: item.link, failedAttempts: item.failedAttempts }) : item.connectivity) : null
    const sig = kernelConnectivitySignature(value)
    if (sig === cached.current.sig) return cached.current.value
    cached.current = { sig, value }
    return value
  })
  return <KernelStatus connectivity={connectivity} name={name} kernelId={id} />
})

export const machineUpdateAdvice = "Update Chariox on that machine and restart it."

/** The indicator with its words, for a row that names the kernel's state; a kernel that needs an update also says how to update it. */
export const KernelStatusLine = memo(function KernelStatusLine({ source, name, kernelId, updateAdvice = machineUpdateAdvice, detail }: { readonly source: { readonly connectivity?: KernelConnectivity | null }; readonly name?: string; readonly kernelId?: string; readonly updateAdvice?: string; /** Words that stay readable on hover beside the status, such as the relay's own error. */ readonly detail?: string | null }) {
  if (!source.connectivity) return null
  return <span className="machines-status" data-tooltip={detail ?? undefined} data-tooltip-placement={detail ? "bottom" : undefined}><KernelStatus connectivity={source.connectivity} name={name} kernelId={kernelId} /><span>{connectivityLabel(source.connectivity)}{source.connectivity.state === "needs-update" && <span className="machines-step"> · {updateAdvice}</span>}</span></span>
})

/** Resolves live connectivity with outline fallback so machine chrome never reads `.connectivity` directly. */
export function resolveKernelConnectivity(live: KernelConnectivity | null, kernel: OutlineKernel | null | undefined): KernelConnectivity | null {
  return live ?? kernel?.connectivity ?? null
}

/** Returns disconnected/reconnecting kernel IDs to reconnect on tap, falling back to the displayed kernel. */
export function reconnectableKernelIds(kernels: readonly OutlineKernel[], fallbackId: KernelId): readonly KernelId[] {
  const targets = kernels
    .filter(kernel => kernel.connectivity?.state === "offline" || kernel.connectivity?.state === "unreachable" || kernel.connectivity?.state === "reconnecting")
    .map(kernel => kernel.id)
  return targets.length > 0 ? targets : [fallbackId]
}

/** True when a chosen machine is not currently connected and should kick off a reconnect on selection. */
export function kernelNeedsReconnect(kernel: OutlineKernel | undefined): boolean {
  return Boolean(kernel?.connectivity && kernel.connectivity.state !== "connected")
}

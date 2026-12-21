// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { connectivityLabel, kernelConnectivity, type KernelConnectivity, type KernelsState, type OutlineKernel } from "@chariox/terminal-domain"
import { useContext } from "react"
import { LocalDeviceKernelContext } from "./use-dictation.js"

/** Plain-words phone connectivity status for transient reconnect and persistent offline states. */
export interface PhoneConnectivityDisplay {
  readonly kind: "reconnecting" | "offline"
  readonly label: string
  readonly hint: string
}

export function phoneConnectivityState(connectivity: KernelConnectivity | null | undefined, thisPhone = false, networkOffline = !deviceOnline()): PhoneConnectivityDisplay | null {
  if (!connectivity) return null
  // Row 1478: losing this phone's own kernel (it restarted, or its page holds a stale local link) is not a network
  // problem; only a device that reports no network is told to check its connection.
  const ownKernel = thisPhone && !networkOffline
  if (connectivity.state === "reconnecting") return { kind: "reconnecting", label: "Reconnecting…", hint: ownKernel ? reconnectingThisPhone : "Reconnecting…" }
  if (connectivity.state === "offline" || connectivity.state === "unreachable") {
    return ownKernel ? { kind: "reconnecting", label: "Reconnecting…", hint: reconnectingThisPhone } : { kind: "offline", label: "Offline", hint: "Offline. Check connection." }
  }
  return null
}

const reconnectingThisPhone = "Reconnecting to this phone…"

/** This device's own network state: the signal the kernel link reports as `networkOffline`. */
function deviceOnline(): boolean {
  return globalThis.navigator?.onLine !== false
}

/** Resolves the selected machine's phone connectivity label (reconnecting or persistent offline) for the compact machine chip. */
export function machineChipPhoneStatus(kernels: KernelsState, id: string, thisPhone: string | null = null): PhoneConnectivityDisplay | null {
  const item = kernels.byId[id]
  const networkOffline = (item?.link?.state === "reconnecting" && item.link.networkOffline === true) || !deviceOnline()
  return phoneConnectivityState(item ? kernelConnectivity(item) : null, thisPhone === id, networkOffline)
}

/**
 * Minimal phone status pill: surfaces "Offline · Check connection" once reconnect settles persistently offline,
 * "Reconnecting to this phone…" while this phone's own kernel is away, or "Reconnecting…" if the machine chip is hidden/absent.
 */
export function PhoneConnectivityPill({ selected, outline, chipVisible = true }: {
  readonly selected: OutlineKernel | null
  readonly outline?: readonly OutlineKernel[]
  readonly chipVisible?: boolean
}) {
  const thisPhone = useContext(LocalDeviceKernelContext)
  const lost = (kernel: OutlineKernel) => kernel.connectivity.state === "offline" || kernel.connectivity.state === "unreachable"
  const status = phoneConnectivityState(selected?.connectivity, !!selected && selected.id === thisPhone)
  const pill = status?.kind === "offline"
    ? { kind: "offline" as const, text: "Offline · Check connection" }
    : status?.kind === "reconnecting" && (!chipVisible || (selected !== null && lost(selected)))
      ? { kind: "reconnecting" as const, text: status.hint }
      : !selected && outline?.some(kernel => kernel.connectivity.state === "reconnecting")
        ? { kind: "reconnecting" as const, text: "Reconnecting…" }
        : !selected && outline?.some(kernel => lost(kernel) && kernel.id === thisPhone) && deviceOnline()
          ? { kind: "reconnecting" as const, text: reconnectingThisPhone }
          : !selected && outline?.some(lost)
            ? { kind: "offline" as const, text: "Offline · Check connection" }
            : null
  if (!pill) return null
  return <div className="phone-connectivity-notice"><span className="phone-connectivity-pill" role="status" aria-live="polite" data-phone-connectivity={pill.kind}>{pill.text}</span></div>
}

/**
 * Every machine indicator renders the status already settled by the domain store. Only a link that was up and is being reopened spins;
 * an unconfirmed or still-connecting machine is grey (checking), never green, until connected. A machine certainly lost or
 * too old to open is red only in the Machines window, where it can be removed or updated; every other surface draws it settled grey. `busy` is for a thing in progress that is not a machine link (a machine starting, a copy running).
 */
export function KernelStatus({ connectivity, name, busy = false }: { readonly connectivity: KernelConnectivity | null; readonly name?: string; readonly busy?: boolean }) {
  const status = connectivity ?? { state: "unknown" as const }
  const waiting = busy || status.state === "reconnecting"
  const steady = status.state === "connected"
  // Remembered or still opening: neither green nor red, and no spinner flash.
  const checking = status.state === "unknown" || status.state === "connecting"
  // A Cloud sign-in that ended is not a lost machine: its dot is the idle one, not the red one.
  const style = busy ? "connecting" : status.state === "reconnecting" ? "reconnecting" : checking ? "checking" : steady ? "reachable" : status.state === "access-expired" && status.issuer === "cloud" ? "signed-out" : "unreachable"
  const label = steady ? "reachable" : connectivityLabel(status)
  return <span className={`kernel-status-dot ${style}`} data-kernel-status={status.state} role="img" aria-label={name ? `Machine ${name} ${label}` : label}>
    {waiting ? <svg viewBox="0 0 16 16" aria-hidden="true">{Array.from({ length: 8 }, (_, index) => <line key={index} x1="8" y1="1" x2="8" y2="4" transform={`rotate(${index * 45} 8 8)`} />)}</svg> : null}
  </span>
}

/** Renders the central status dot for a kernel id from the store without views reading connection state. */
export function KernelStatusOf({ kernels, id, name }: { readonly kernels: { readonly byId: Readonly<Record<string, { readonly connectivity: KernelConnectivity; readonly machinePresence?: KernelsState["byId"][string]["machinePresence"]; readonly link?: KernelsState["byId"][string]["link"]; readonly failedAttempts?: number } | undefined>> }; readonly id: string; readonly name?: string }) {
  const item = kernels.byId[id]
  const connectivity = item ? (item.machinePresence !== undefined ? kernelConnectivity({ connectivity: item.connectivity, machinePresence: item.machinePresence, link: item.link, failedAttempts: item.failedAttempts }) : item.connectivity) : null
  return <KernelStatus connectivity={connectivity} name={name} />
}

/** The indicator with its words, for a row that names the kernel's state; a kernel that needs an update also says how to update it. */
export function KernelStatusLine({ source, name, updateAdvice = "Update Chariox on that machine and restart it.", detail }: { readonly source: { readonly connectivity?: KernelConnectivity | null }; readonly name?: string; readonly updateAdvice?: string; /** Words that stay readable on hover beside the status, such as the relay's own error. */ readonly detail?: string | null }) {
  if (!source.connectivity) return null
  return <span className="machines-status" data-tooltip={detail ?? undefined} data-tooltip-placement={detail ? "bottom" : undefined}><KernelStatus connectivity={source.connectivity} name={name} /><span>{connectivityLabel(source.connectivity)}{source.connectivity.state === "needs-update" && <span className="machines-step"> · {updateAdvice}</span>}</span></span>
}

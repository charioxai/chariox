// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Data-layer connectivity projections for the Prompt bar so prompt-bar.tsx never branches on raw kernel connectivity states.
import {
  kernelConnectivity,
  kernelEntrySupportsServiceTier,
  kernelEntrySupportsUsageAlert,
  kernelIsListed,
  listedKernelIds,
  promptFailureCause,
  shownKernelIds,
  type KernelId,
  type KernelsState,
  type PromptFailureCause,
} from "@chariox/terminal-domain"
import { canStartFooterNewRoom, isFooterNewRoomWarming, type resolveFooterNewRoom } from "../new-room-selection.js"
import type { NewRoomPromptSelection } from "../new-room-prompt-settings.js"

type FooterNewRoomState = ReturnType<typeof resolveFooterNewRoom>
type KernelEntry = KernelsState["byId"][KernelId]

/** Narrow signature of kernel metadata/connectivity consumed by `PromptBarInner`, ignoring heartbeat ticks. */
export function promptKernelsSignature(kernels: KernelsState): string {
  const parts: string[] = [
    listedKernelIds(kernels).join("\x1f"),
    shownKernelIds(kernels).join("\x1f"),
  ]
  for (const id of Object.keys(kernels.byId).sort()) {
    const entry = kernels.byId[id as KernelId]
    if (!entry) continue
    const conn = kernelConnectivity(entry)
    parts.push(
      `${id}\x1f${entry.name}\x1f${kernelIsListed(entry) ? 1 : 0}\x1f${conn.state}\x1f${kernelEntrySupportsServiceTier(entry) ? 1 : 0}\x1f${kernelEntrySupportsUsageAlert(entry) ? 1 : 0}`,
    )
  }
  return parts.join("\x1e")
}

/** Whether the footer new-Room flow can start immediately or is still warming for its selected machine. */
export function footerNewRoomReadiness(
  footerNewRoom: FooterNewRoomState | null,
  directoryReady: boolean,
  picks: NewRoomPromptSelection["picks"],
): { readonly connected: boolean; readonly waiting: boolean; readonly canStart: boolean; readonly warming: boolean; readonly key: string } {
  const state = footerNewRoom?.present ? kernelConnectivity(footerNewRoom.present).state : null
  const canStart = Boolean(
    footerNewRoom
    && canStartFooterNewRoom(footerNewRoom, picks, state)
    && footerNewRoom.kernel !== null
    && footerNewRoom.form.create.ready,
  )
  const warming = Boolean(
    footerNewRoom
    && isFooterNewRoomWarming(footerNewRoom, directoryReady, picks, state),
  )
  const waiting = !!footerNewRoom && (!directoryReady || (footerNewRoom.kernel !== null && (state === "connecting" || state === "unknown" || state === "reconnecting")))
  return { connected: state === "connected", waiting, canStart, warming, key: `${canStart ? 1 : 0}:${warming ? 1 : 0}:${state ?? ""}` }
}

/** Non-null failure cause when a kernel is definitely out of reach and must refuse a prompt send immediately without leaving the draft. */
export function promptSendBlockCause(entry: KernelEntry | undefined): PromptFailureCause | null {
  if (!entry) return null
  const connectivity = kernelConnectivity(entry)
  if (
    connectivity.state === "offline"
    || connectivity.state === "unreachable"
    || connectivity.state === "access-expired"
    || connectivity.state === "needs-update"
  ) {
    return promptFailureCause(connectivity, undefined)
  }
  return null
}

/** Failure cause for a refused send against `entry`. */
export function promptFailureCauseForKernel(entry: KernelEntry | undefined, error: unknown): PromptFailureCause {
  return promptFailureCause(entry && kernelConnectivity(entry), error)
}

/** Opaque connectivity state token passed to effects and MachinePrompt so they refresh when the target machine's reachability changes. */
export function promptKernelChangeToken(entry: KernelEntry | undefined): string {
  return entry ? kernelConnectivity(entry).state : ""
}

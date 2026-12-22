// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The machine chip: the one place that picks the machine every machine service shows. The System bar and the phone bar both draw it.
// It shows the selected machine (central connection dot, name, chevron), opens the standard machine list menu (with per-row inline rename),
// and shows a small amber warning icon when the focused agent runs on another machine; nothing switches by itself.
import { useContext, useState, memo, useMemo, useRef, useSyncExternalStore } from "react"

import type { Desk } from "@chariox/terminal-os-model"
import { activeTabForFrame } from "@chariox/terminal-os-model"
import { agentsOfRoom, kernelConnectivity, type KernelConnectivity, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"

import { renameMachineThrough } from "./data/rename-machine-through.js"
import { useAction } from "./data/use-action.js"
import { Icon } from "./icon.js"
import { kernelConnectivitySignature, KernelStatus, phoneConnectivityState } from "./kernel-status.js"
import { LocalDeviceKernelContext } from "./use-dictation.js"
import { KernelChooser } from "./lazy-surfaces.js"
import { useSelectedMachine } from "./selected-machine.js"
import { windowKeyOf } from "./window-registry.js"

const noopSubscribe = () => () => {}

export type MachineChipFocusedRoom = {
  readonly kernelId: KernelId
  readonly roomId: string
  readonly agentId: string | null
}

/** Narrow identity of the focused Room tab (if any) so non-Room desk transitions keep MachineChip stable. */
export function machineChipFocusedRoom(desk: Desk | null): MachineChipFocusedRoom | null {
  const focusedFrame = desk?.windows.find(frame => frame.id === desk.focusedWindowId && !frame.minimized)
  const focusedTab = focusedFrame ? activeTabForFrame(focusedFrame) : null
  if (focusedTab?.kind !== "room" || typeof focusedTab.kernel !== "string" || typeof focusedTab.roomId !== "string") return null
  const selectedAgentId = focusedTab.promptAgentId === null || typeof focusedTab.promptAgentId === "string" ? focusedTab.promptAgentId : focusedTab.agentId
  return { kernelId: focusedTab.kernel as KernelId, roomId: focusedTab.roomId, agentId: typeof selectedAgentId === "string" ? selectedAgentId : null }
}

/** The focused window is Settings, where an outdated machine may be picked so it can be updated. */
export function machineChipInSettings(desk: Desk | null): boolean {
  const focusedFrame = desk?.windows.find(frame => frame.id === desk.focusedWindowId && !frame.minimized)
  return focusedFrame !== undefined && windowKeyOf(activeTabForFrame(focusedFrame)) === "settings"
}

export const MachineChip = memo(function MachineChip({ navigator, kernels: outline, desk, focusedRoom, inSettings = machineChipInSettings(desk ?? null), updateBadge, compact = false }: { readonly navigator: Navigator; readonly kernels: readonly OutlineKernel[]; readonly desk?: Desk | null; readonly inSettings?: boolean; /** Pre-narrowed focused Room identity; when passed, MachineChip skips raw desk churn across non-Room transitions. */ readonly focusedRoom?: MachineChipFocusedRoom | null; /** How many updates wait on a machine (row 989): shown beside it in the menu. */ readonly updateBadge?: ((id: KernelId) => number) | undefined; readonly compact?: boolean }) {
  const { kernel: selected, select, handset } = useSelectedMachine()
  const connectivityCache = useRef<{ sig: string; value: KernelConnectivity | null }>({ sig: "", value: null })
  const selectedConnectivity = useSyncExternalStore(
    selected ? navigator.kernels.subscribe : noopSubscribe,
    () => {
      const entry = selected ? navigator.kernels.get().byId[selected.id] : undefined
      const value = entry ? kernelConnectivity(entry) : null
      const sig = kernelConnectivitySignature(value)
      if (sig === connectivityCache.current.sig) return connectivityCache.current.value
      connectivityCache.current = { sig, value }
      return value
    },
  )
  const renameMachine = useAction("machine.rename", async (id: KernelId, name: string) => renameMachineThrough(navigator)(id, name))
  const [chooser, setChooser] = useState<HTMLElement | null>(null)
  const activeRoom = focusedRoom !== undefined ? focusedRoom : machineChipFocusedRoom(desk ?? null)
  // A Room follows its agent's machine; the warning icon only appears when that is not the machine the services show.
  const agentMachine = selected && activeRoom ? outline.find(candidate => candidate.id === activeRoom.kernelId && candidate.id !== selected.id) : undefined
  const watchRemoteAgent = Boolean(agentMachine && activeRoom)
  const focusedAgentName = useSyncExternalStore(
    watchRemoteAgent ? navigator.agents.subscribe : noopSubscribe,
    () => {
      if (!agentMachine || !activeRoom) return undefined
      const roomAgents = agentsOfRoom(navigator.agents.get(), agentMachine.id, activeRoom.roomId).filter(agent => !agent.hidden)
      const focusedAgent = (activeRoom.agentId ? roomAgents.find(agent => agent.id === activeRoom.agentId) : undefined) ?? roomAgents[0]
      return focusedAgent?.name || "This agent"
    },
  )
  const warningText = agentMachine && selected ? `${focusedAgentName ?? "This agent"} runs on ${agentMachine.name}, not ${selected.name}.\nSome features may be limited.` : undefined
  const thisPhone = useContext(LocalDeviceKernelContext)
  // Row 1478: a drop because the phone itself has no network is not "this phone's kernel is away".
  const linkNetworkOffline = useSyncExternalStore(
    selected ? navigator.kernels.subscribe : noopSubscribe,
    () => {
      const link = selected ? navigator.kernels.get().byId[selected.id]?.link : undefined
      return link?.state === "reconnecting" && link.networkOffline === true
    },
  )
  const phoneStatus = compact && selected ? phoneConnectivityState(selectedConnectivity, selected.id === thisPhone, linkNetworkOffline || undefined) : null
  const chooserKernels = useMemo(() => {
    if (!chooser) return outline
    const byId = navigator.kernels.get().byId
    let changed = false
    const next = outline.map(kernel => {
      const freshLastSeenAt = byId[kernel.id]?.lastSeenAt
      if (freshLastSeenAt === undefined || freshLastSeenAt === kernel.lastSeenAt) return kernel
      changed = true
      return { ...kernel, lastSeenAt: freshLastSeenAt }
    })
    return changed ? next : outline
  }, [chooser, outline, navigator])
  return <>
    {selected ? <button type="button" className="sidebar-kernel-chooser prompt-setting machine-chip" data-machine-chip={selected.id} data-connectivity-state={phoneStatus?.kind} data-agent-elsewhere={agentMachine ? "true" : undefined} aria-label={phoneStatus ? `Machine ${selected.name}, ${phoneStatus.hint}` : `Machine ${selected.name}`} title={phoneStatus ? `${selected.name} — ${phoneStatus.hint}` : undefined} aria-haspopup="menu" aria-expanded={chooser !== null}
      onClick={event => setChooser(chooser ? null : event.currentTarget)}>
      <KernelStatus connectivity={selectedConnectivity} name={selected.name} />
      {phoneStatus ? <span className="machine-chip-status" data-connectivity-label={phoneStatus.kind}>{phoneStatus.label}</span> : <span>{selected.name}</span>}
      {warningText ? <span className="machine-chip-warning" data-agent-elsewhere-warning role="img" aria-label={warningText} data-tooltip={warningText} data-tooltip-placement="bottom" data-tooltip-align="end"><Icon name="warning" /></span> : null}
      <Icon name="chevron" />
    </button> : null}
    {chooser ? <KernelChooser anchor={chooser} kernels={chooserKernels} note={id => id === handset ? "This phone" : null} selected={selected?.id ?? ""} {...(updateBadge ? { badge: updateBadge } : {})} allowOutdated={inSettings} choose={id => { setChooser(null); select(id as KernelId) }} rename={renameMachine.run} close={() => setChooser(null)} /> : null}
  </>
})

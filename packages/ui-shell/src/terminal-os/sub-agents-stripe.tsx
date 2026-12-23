// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The one stripe for every sub-agent of a room agent, at the top of the stack under its panel, and the lazy card it opens:
// the sub-agents as a list, status only. Both reuse the other stripes and the navigator's tree rows. A decision a
// sub-agent holds for the person is an ordinary question card of the room agent, never shown here.
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { useEffect, useLayoutEffect, useMemo, useRef, useState, memo, useSyncExternalStore } from "react"
import { ActionControl } from "./action-control.js"
import { useAgentPaneCommands } from "./agent-pane-commands.js"
import { agentsOfRoom, type AgentRef, type Navigator } from "@chariox/terminal-domain"
import { useDeferredChunk } from "./deferred-chunk.js"
import { Icon } from "./icon.js"
import { Overlay } from "./overlay.js"
import { PromptSettings } from "./prompt-settings.js"
import { livenessNeedsClock } from "./pane-activity.js"
import { usePaneNow } from "./pane-tick.js"
import { useKernelUnreachable } from "./kernel-unreachable.js"
import { reportUiError } from "./ui-error.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useActionFailureNotice } from "./data/data-context.js"
import { formatRollbackReason, useAction } from "./data/use-action.js"
import { subAgentRows, subAgentStripe, type SubAgentRow } from "./sub-agent-list.js"
import { useCompact } from "./use-compact.js"
import { loadSubAgentUi, subAgentUiChunk } from "./sub-agent-ui-chunk.js"
import type { SubAgentsCardHostDeps } from "./sub-agent-ui.js"
import type { AgentTree } from "./sub-agent-tree.js"

/** `null` while the room agent has no visible (non-hidden) sub-agents: the stripe is absent then, and its card with it. */
export const SubAgentsStripe = memo(function SubAgentsStripe({ navigator, room, tree, onOpenSubAgent, readOnly = false }: { readonly navigator: Navigator; readonly room: AgentRef; readonly tree: AgentTree; readonly onOpenSubAgent: (agentId: string) => void; readonly readOnly?: boolean }) {
  const [open, setOpen] = useState(false)
  // Optimistically hide the stripe at this tree rev while HideSubAgents settles; a newer tree rev from the kernel takes over.
  const [optimisticallyHiddenRev, setOptimisticallyHiddenRev] = useState<number | null>(null)
  const notifyFailure = useActionFailureNotice()
  useEffect(() => {
    if (optimisticallyHiddenRev !== null && tree.rev !== optimisticallyHiddenRev) setOptimisticallyHiddenRev(null)
  }, [tree.rev, optimisticallyHiddenRev])
  const hideAll = useAction("sub-agent.hide", async (target: AgentRef, rev: number) => {
    setOptimisticallyHiddenRev(rev)
    try {
      await navigator.prompts.hideSubAgents(target, true)
    } catch (error) {
      setOptimisticallyHiddenRev(null)
      reportUiError("sub-agent.hide", error)
      notifyFailure?.(formatRollbackReason("Couldn’t hide sub-agents", error instanceof Error ? error.message : String(error)))
    }
  })
  const row = useRef<HTMLElement | null>(null)
  const stripe = subAgentStripe(tree)
  const visibleCount = tree.nodes.filter(node => node.hidden !== true).length
  const unreachable = useKernelUnreachable(navigator, room.kernelId)
  const text = unreachable ? `${visibleCount} ${visibleCount === 1 ? "sub-agent" : "sub-agents"} not reachable` : stripe?.text
  // The stripe arrives at the top of a stack that may be scrolled to its end: show it (not scrollIntoView: the stripe's entry animation offsets its box).
  useLayoutEffect(() => { if (row.current?.parentElement) row.current.parentElement.scrollTop = 0 }, [])
  useAgentPaneCommands(row, envelope => {
    if (envelope.command.kind !== "subAgents") return
    envelope.handled = true
    const next = envelope.command.open ?? !open
    setOpen(next)
    envelope.detail = { open: next }
  })
  if (!stripe || optimisticallyHiddenRev === tree.rev) return null
  const warm = () => { void loadSubAgentUi().catch(() => {}) }
  return (
    <>
      <article ref={row} className="agent-work-item ap-enter" data-sub-agents-stripe data-needs-you={!unreachable && stripe.needsYou ? "" : undefined}>
        <span className="work-kind">Agents</span>
        <ActionControl action="agent.sub_agents"><ToolbarButton className="work-copy" data-action="open-sub-agents" data-tooltip={text} data-tooltip-overflow="span" label={`Sub-agents: ${text}. Open the list`} aria-haspopup="dialog" onPointerEnter={warm} onFocus={warm} onClick={() => setOpen(true)}><span>{text}</span></ToolbarButton></ActionControl>
        {!readOnly && !unreachable
          ? <ActionControl action="agent.sub_agents"><ToolbarButton className="work-icon-action" data-action="hide-sub-agents" label="Hide sub-agents" data-tooltip="Hide sub-agents" disabled={hideAll.busy} onClick={() => { void hideAll.run(room, tree.rev) }}><Icon name="close" /></ToolbarButton></ActionControl>
          : null}
      </article>
      {open ? <SubAgentsCardHost navigator={navigator} room={room} tree={tree} unreachable={unreachable} onOpenSubAgent={onOpenSubAgent} onClose={() => setOpen(false)} /> : null}
    </>
  )
})

const SubAgentsCardHost = memo(function SubAgentsCardHost({ navigator, room, tree, unreachable, onOpenSubAgent, onClose }: { readonly navigator: Navigator; readonly room: AgentRef; readonly tree: AgentTree; readonly unreachable: boolean; readonly onOpenSubAgent: (agentId: string) => void; readonly onClose: () => void }) {
  const compact = useCompact()
  const chunk = useDeferredChunk(subAgentUiChunk)
  const ticking = tree.nodes.some(node => node.state !== "idle" && node.state !== "ended" && node.state !== "error" && node.state !== "time_limit_ended" && livenessNeedsClock(node.liveness))
  const now = usePaneNow(ticking)
  const kernelName = useSyncExternalStore(
    navigator.kernels.subscribe,
    () => navigator.kernels.get().byId[room.kernelId]?.name ?? room.kernelId,
  )
  const deps: SubAgentsCardHostDeps = useMemo(() => ({
    useChoiceMenu,
    useAgents: () => {
      const roomAgents = useSyncExternalStore(
        navigator.agents.subscribe,
        () => agentsOfRoom(navigator.agents.get(), room.kernelId, room.sessionId),
      )
      return useMemo(() => ({ [room.kernelId]: { [room.sessionId]: roomAgents } }), [roomAgents])
    },
    renderConfig: (row: SubAgentRow) => <PromptSettings navigator={navigator} agent={{ ...room, agentId: row.id }} reported={row.config} kernelName={kernelName} working={false} />,
    reportError: reportUiError,
  }), [navigator, room, kernelName])
  if (chunk === "loading") return null
  if (chunk === "failed") return (
    <Overlay label="Sub-agents" className="app-popup work-editor-popup" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={onClose}>
      <div className="app-popup-body"><p role="alert" data-chunk-load-failed>Sub-agents list did not load.</p></div>
    </Overlay>
  )
  return (
    <Overlay label="Sub-agents" className="app-popup work-editor-popup sub-agents-popup" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={onClose}>
      <chunk.SubAgentsCardBody navigator={navigator} room={room} rows={subAgentRows(tree, now)} unreachable={unreachable} open={id => { onOpenSubAgent(id); onClose() }} deps={deps} />
    </Overlay>
  )
})

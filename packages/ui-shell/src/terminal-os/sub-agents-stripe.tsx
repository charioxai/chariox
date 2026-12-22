// SPDX-License-Identifier: AGPL-3.0-only
// The one stripe for every sub-agent of a room agent, at the top of the stack under its panel, and the lazy card it opens:
// the sub-agents as a list, status only. Both reuse the other stripes and the navigator's tree rows. A decision a
// sub-agent holds for the person is an ordinary question card of the room agent, never shown here.
import { memo, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from "react"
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
import { useCompact } from "./use-compact.js"
import { useAction } from "./data/use-action.js"
import { subAgentRows, subAgentStripe, type SubAgentRow, type SubAgentStripe } from "./sub-agent-list.js"
import { loadSubAgentUi, subAgentUiChunk } from "./sub-agent-ui-chunk.js"
import type { SubAgentsCardHostDeps } from "./sub-agent-ui.js"
import type { AgentTree } from "./sub-agent-tree.js"

/** `null` while the room agent has no sub-agents: the stripe is absent then, and its card with it. */
export const SubAgentsStripe = memo(function SubAgentsStripe({ navigator, room, tree, onOpenSubAgent, readOnly = false }: { readonly navigator: Navigator; readonly room: AgentRef; readonly tree: AgentTree; readonly onOpenSubAgent: (agentId: string) => void; readonly readOnly?: boolean }) {
  const [open, setOpen] = useState(false)
  const stop = useAction("sub-agent.stop", (counted: AgentRef, running: SubAgentStripe["running"]) => stopAll(navigator, counted, running))
  // What the × counted when it was clicked: the confirmation stops exactly these turns in this Room, never a turn that replaced one while it was open.
  const [confirming, setConfirming] = useState<{ readonly room: AgentRef; readonly running: SubAgentStripe["running"] } | null>(null)
  const row = useRef<HTMLElement | null>(null)
  const stripe = subAgentStripe(tree)
  const unreachable = useKernelUnreachable(navigator, room.kernelId)
  const text = unreachable ? `${tree.nodes.length} ${tree.nodes.length === 1 ? "sub-agent" : "sub-agents"} not reachable` : stripe?.text
  // The stripe arrives at the top of a stack that may be scrolled to its end: show it (not scrollIntoView: the stripe's entry animation offsets its box).
  useLayoutEffect(() => { if (row.current?.parentElement) row.current.parentElement.scrollTop = 0 }, [])
  if (!stripe) return null
  const warm = () => { void loadSubAgentUi().catch(() => {}) }
  return (
    <>
      <article ref={row} className="agent-work-item ap-enter" data-sub-agents-stripe data-needs-you={!unreachable && stripe.needsYou ? "" : undefined}>
        <span className="work-kind">Agents</span>
        <button type="button" className="work-copy" data-action="open-sub-agents" data-tooltip={text} data-tooltip-overflow="span" aria-label={`Sub-agents: ${text}. Open the list`} aria-haspopup="dialog" onPointerEnter={warm} onFocus={warm} onClick={() => setOpen(true)}><span>{text}</span></button>
        {!readOnly && !unreachable && stripe.running.length > 0
          ? <button type="button" className="work-icon-action work-delete" data-action="stop-sub-agents" aria-label={`Cancel ${stripe.running.length} running ${stripe.running.length === 1 ? "sub-agent" : "sub-agents"}`} data-tooltip="Cancel all" aria-haspopup="dialog" disabled={stop.busy} onClick={() => setConfirming({ room, running: stripe.running })}><Icon name="close" /></button>
          : null}
      </article>
      {open ? <SubAgentsCardHost navigator={navigator} room={room} tree={tree} unreachable={unreachable} onOpenSubAgent={onOpenSubAgent} onClose={() => setOpen(false)} /> : null}
      {confirming ? <CancelAllConfirmation label="Cancel sub-agents" action="sub-agents" question="Are you sure you want to cancel all sub-agents?" keep="Keep running"
        onClose={() => setConfirming(null)} onConfirm={() => { setConfirming(null); void stop.run(confirming.room, confirming.running) }} /> : null}
    </>
  )
})

/** A row's × asks first, in the shell's headerless popup (the one a window close with several tabs asks in): nothing is
 * cancelled until the person confirms; Esc, a click outside or the first button leaves everything running. */
export const CancelAllConfirmation = memo(function CancelAllConfirmation({ label, action, question, keep, onClose, onConfirm }: { readonly label: string; readonly action: string; readonly question: ReactNode; readonly keep: string; readonly onClose: () => void; readonly onConfirm: () => void }) {
  const compact = useCompact()
  return (
    <Overlay label={label} className="app-popup" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={onClose}>
      <div className="app-popup-body">
        <p>{question}</p>
        <div className="dialog-actions">
          <button type="button" className="button-secondary" data-autofocus data-action={`keep-${action}`} onClick={onClose}>{keep}</button>
          <button type="button" className="button-danger" data-solid="true" data-action={`confirm-cancel-${action}`} onClick={onConfirm}>Cancel all</button>
        </div>
      </div>
    </Overlay>
  )
})

/** The stripe's ×: a Stop of exactly each turn the row counted, in the Room each sub-agent runs in; the kernel checks each
 * against the owner as for any Stop. A turn that ended before the click is not a failure: nothing of that sub-agent is cancelled. */
async function stopAll(navigator: Navigator, room: AgentRef, running: SubAgentStripe["running"]) {
  const results = await Promise.allSettled(running.map(node => navigator.prompts.stopSubAgent({ ...room, sessionId: node.roomId ?? room.sessionId, agentId: node.agentId }, node.promptId)))
  for (const result of results) if (result.status === "rejected" && !turnAlreadyEnded(result.reason)) reportUiError("sub-agent.stop", result.reason)
}

/** The kernel's answer to a Stop whose turn is no longer current. */
const turnAlreadyEnded = (error: unknown) => /no_active_prompt|no active prompt/i.test(`${(error as { code?: unknown })?.code ?? ""} ${(error as { message?: unknown })?.message ?? error}`)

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

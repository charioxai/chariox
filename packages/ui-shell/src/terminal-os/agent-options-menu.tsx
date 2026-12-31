// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { MenuRow } from "../design-system/MenuRow.js"
import { memo, useEffect, useRef, useState, type ReactNode } from "react"
import { createPortal } from "react-dom"
import type { AgentRef, Navigator, RoomAgent, RoomTranscript } from "@chariox/terminal-domain"
import { AgentInstructionsEditor, AgentInstructionsOption } from "./agent-instructions.js"
import { AgentSettingRows, ReadOnlySettingRows } from "./agent-setting-rows.js"
import { AgentChoices, useAgentSettings, type AgentSettings, type ReportedSettings } from "./agent-settings.js"
import { ActionControl } from "./action-control.js"
import { DeleteAgentConfirm, useRunningAgentsForDelete } from "./delete-agent-confirm.js"
import { Icon } from "./icon.js"
import { RemoteJobPolicyOption } from "./remote-job-policy.js"
import { reportUiError } from "./ui-error.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import "./press-styles.js"

/** Beside its trigger when there is room, else on the other side; on the shell itself because a pane clips what overflows it. */
const OptionsMenuFrame = memo(function OptionsMenuFrame({ name, trigger, onClose, onPointerEnter, children }: { readonly name: string; readonly trigger: HTMLElement; readonly onClose: () => void; readonly onPointerEnter?: () => void; readonly children: ReactNode }) {
  const menu = useRef<HTMLDivElement | null>(null)
  const compact = useCompact()
  useChoiceMenu(trigger, menu, onClose)
  useFastTouchTap(menu, compact, ".agent-option-row", ".provider-menu, .agent-option-list")
  const host = trigger.closest<HTMLElement>(".shell") ?? trigger.ownerDocument.body
  return createPortal(
    <div ref={menu} data-carried-options={trigger.closest(".carry-panel") ? true : undefined} className="provider-menu agent-options-menu agent-row-options-menu" role="menu" aria-label={`${name} options`} onPointerEnter={onPointerEnter}>{children}</div>,
    host,
  )
})

export const AgentOptionsMenuBody = memo(function AgentOptionsMenuBody({ agent, transcripts, trigger, onClose, ready = true, navigator, target }: { readonly ready?: boolean; readonly navigator: Navigator; readonly target: AgentRef; readonly agent: Pick<RoomAgent, "name" | "provider"> & Partial<RoomAgent>; readonly transcripts?: Readonly<Record<string, RoomTranscript>>; readonly trigger: HTMLElement; readonly onClose: () => void }) {
  const controls = useAgentSettings(navigator, target, ready)
  const running = useRunningAgentsForDelete(navigator, target, agent, transcripts)
  const [confirmingDelete, setConfirmingDelete] = useState(false)
  const [editingInstructions, setEditingInstructions] = useState(false)
  const close = () => { controls.close(); onClose() }
  // An idle agent leaves at once with Undo; running work asks first and names what will stop. The question replaces the menu, so the pane's header loads neither.
  const remove = () => {
    if (running.length === 0) { navigator.prompts.deleteAgentWithUndo(target); close(); return }
    controls.close()
    setConfirmingDelete(true)
  }
  if (confirmingDelete) {
    return <DeleteAgentConfirm agentName={agent.name} targetId={target.agentId} running={running} host={trigger.closest<HTMLElement>(".shell") ?? trigger.ownerDocument.body}
      onCancel={() => { onClose(); trigger.focus() }} onConfirm={() => { navigator.prompts.deleteAgentWithUndo(target); onClose() }} />
  }
  if (editingInstructions) {
    return <AgentInstructionsEditor navigator={navigator} target={target} name={agent.name} host={trigger.closest<HTMLElement>(".shell") ?? trigger.ownerDocument.body} onClose={() => { onClose(); trigger.focus() }} />
  }
  return (
    <OptionsMenuFrame name={agent.name} trigger={trigger} onClose={close} onPointerEnter={controls.cancelClose}>
      <AgentOptions menu controls={controls} navigator={navigator} target={target} onEditInstructions={() => { controls.close(); setEditingInstructions(true) }} onDelete={remove} onDone={close} />
    </OptionsMenuFrame>
  )
})

export const SubAgentOptionsMenuBody = memo(function SubAgentOptionsMenuBody({ name, settings, trigger, onClose }: { readonly name: string; readonly settings: ReportedSettings; readonly trigger: HTMLElement; readonly onClose: () => void }) {
  return (
    <OptionsMenuFrame name={name} trigger={trigger} onClose={onClose}>
      <div className="agent-option-list agent-details-option-list"><ReadOnlySettingRows settings={settings} /></div>
    </OptionsMenuFrame>
  )
})

/** The prototype's agent details: the settings, what the agent runs on (`children`), then Archive and Delete. Shared by the pane's menu and the Room panel's hover flyout. */
export const AgentOptions = memo(function AgentOptions({ controls, navigator, target, onEditInstructions, onDelete, onDone, children, menu = false }: { readonly menu?: boolean; readonly controls: AgentSettings; readonly navigator: Navigator; readonly target: AgentRef; readonly onEditInstructions: () => void; readonly onDelete: () => void; readonly onDone: () => void; readonly children?: ReactNode }) {
  const [confirm, setConfirm] = useState<"hide" | null>(null)
  useEffect(() => { if (!confirm) return; const timer = setTimeout(() => setConfirm(null), 2200); return () => clearTimeout(timer) }, [confirm])
  const manage = (action: "hide" | "delete") => {
    // The caller deletes at once with Undo (UI-OPTIMISTIC-01) when idle and confirms when work is running.
    if (action === "delete") { onDelete(); return }
    if (confirm !== action) { setConfirm(action); return }
    // Hide leaves the canvas at once (UI-OPTIMISTIC-01); close the menu without waiting for the kernel.
    onDone()
    void navigator.prompts.hideAgent(target, true).catch(error => reportUiError("agent-config.manage", error))
  }
  return (
    <>
      <div className="agent-option-list agent-details-option-list"><AgentSettingRows settings={controls} menu={menu} /><AgentInstructionsOption navigator={navigator} target={target} onEdit={onEditInstructions} onEnter={controls.close} /><RemoteJobPolicyOption navigator={navigator} kernelId={target.kernelId} scope={{ sessionId: target.sessionId, agentId: target.agentId }} onOpen={controls.close} otherOpen={controls.open !== null} /></div>
      {children}
      <div className="agent-option-list agent-details-actions">
        <ActionControl action="room.agent_hide"><MenuRow className="agent-management-option" role={menu ? "menuitem" : undefined} onPointerEnter={event => controls.closeOnHover(event.currentTarget)} onFocus={controls.close} data-action={confirm === "hide" ? "confirm-hide-agent" : "hide-agent"} onClick={() => manage("hide")}><span>{confirm === "hide" ? "Confirm hide" : "Hide"}</span><Icon name="eye-closed" /></MenuRow></ActionControl>
        <ActionControl action="room.agent_delete"><MenuRow className="agent-delete-option" role={menu ? "menuitem" : undefined} onPointerEnter={event => controls.closeOnHover(event.currentTarget)} onFocus={controls.close} data-action="delete-agent" onClick={() => manage("delete")}><span>Delete agent</span><Icon name="trash" /></MenuRow></ActionControl>
      </div>
      <AgentChoices settings={controls} hover />
    </>
  )
})

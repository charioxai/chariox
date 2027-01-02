// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The menu of a Room panel row, opened by the row's dots: Configuration (a second menu with the agent's settings), Hide and Delete.
import { MenuRow } from "../design-system/MenuRow.js"
import { memo, useEffect, useLayoutEffect, useRef, useState } from "react"
import { createPortal } from "react-dom"

import type { AgentRef, Navigator, RoomAgent, RoomTranscript } from "@chariox/terminal-domain"
import { AgentInstructionsEditor, AgentInstructionsOption } from "./agent-instructions.js"
import { AgentSettingRows } from "./agent-setting-rows.js"
import { AgentChoices, useAgentSettings } from "./agent-settings.js"
import { ActionControl } from "./action-control.js"
import { DeleteAgentConfirm, useRunningAgentsForDelete } from "./delete-agent-confirm.js"
import { useOutsidePressDismiss } from "./dismiss-gesture.js"
import { Icon } from "./icon.js"
import { PhoneSheet } from "./phone-sheet.js"
import { RemoteJobPolicyOption } from "./remote-job-policy.js"
import { isPhoneSheetMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import "./press-styles.js"

const edge = 8
const gap = 4

/** Puts a menu beside an anchor, on the other side when it does not fit, and keeps it inside the window. */
function usePlaced(menu: React.RefObject<HTMLElement | null>, anchor: HTMLElement, below: boolean) {
  useLayoutEffect(() => {
    const view = anchor.ownerDocument.defaultView
    if (!view) return
    const place = (size?: { readonly width: number; readonly height: number }) => {
      const element = menu.current
      if (!element || element.ownerDocument.hidden || isPhoneSheetMenu(element)) return
      const rect = anchor.getBoundingClientRect()
      const width = size ? size.width : element.offsetWidth
      const height = size ? size.height : element.offsetHeight
      const right = below ? rect.left : rect.right + gap
      const left = right + width <= view.innerWidth - edge ? right : Math.max(edge, (below ? rect.right : rect.left - gap) - width)
      const top = Math.max(edge, Math.min(view.innerHeight - height - edge, below ? rect.bottom + gap : rect.top))
      const nextLeft = `${left}px`
      const nextTop = `${top}px`
      if (element.style.left !== nextLeft) element.style.left = nextLeft
      if (element.style.top !== nextTop) element.style.top = nextTop
    }
    let observer: ResizeObserver | null = null
    const attachDesktop = () => {
      const element = menu.current
      if (!observer && element && typeof view.ResizeObserver === "function") {
        observer = new view.ResizeObserver(entries => {
          const box = entries[entries.length - 1]?.borderBoxSize?.[0]
          place(box && box.inlineSize > 0 && box.blockSize > 0 ? { width: box.inlineSize, height: box.blockSize } : undefined)
        })
        observer.observe(element)
      }
    }
    const detachDesktop = () => {
      observer?.disconnect()
      observer = null
    }
    const onWindowResize = () => {
      const element = menu.current
      if (!element || isPhoneSheetMenu(element)) { detachDesktop(); return }
      attachDesktop()
      place()
    }
    const current = menu.current
    if (current && !isPhoneSheetMenu(current)) {
      place()
      attachDesktop()
    }
    view.addEventListener("resize", onWindowResize)
    return () => { detachDesktop(); view.removeEventListener("resize", onWindowResize) }
  }, [anchor, menu, below])
}

export const RoomAgentMenu = memo(function RoomAgentMenu({ navigator, target, agent, transcripts, anchor, hide, onClose }: {
  readonly navigator: Navigator
  readonly target: AgentRef
  readonly agent: Pick<RoomAgent, "name"> & Partial<RoomAgent>
  readonly transcripts?: Readonly<Record<string, RoomTranscript>>
  /** The dots button that opened the menu. */
  readonly anchor: HTMLElement
  /** Absent where the window has no panes to hide an agent from (a Workflow window). */
  readonly hide?: () => void
  readonly onClose: () => void
}) {
  const controls = useAgentSettings(navigator, target)
  const running = useRunningAgentsForDelete(navigator, target, agent, transcripts)
  const menu = useRef<HTMLDivElement | null>(null)
  const submenu = useRef<HTMLDivElement | null>(null)
  const configuration = useRef<HTMLButtonElement | null>(null)
  const [opened, setOpened] = useState(false)
  const openedRef = useRef(opened)
  openedRef.current = opened
  const [confirmingDelete, setConfirmingDelete] = useState(false)
  const [editingInstructions, setEditingInstructions] = useState(false)
  const compact = useCompact()
  usePlaced(menu, anchor, true)
  useFastTouchTap(menu, compact, ".agent-option-row", ".provider-menu, .agent-option-list")
  useOutsidePressDismiss(
    () => anchor.ownerDocument,
    !confirmingDelete && !editingInstructions,
    target => Boolean(menu.current?.contains(target) || submenu.current?.contains(target) || anchor.contains(target) || target?.closest?.(".agent-option-submenu, [data-phone-menu-scrim], .phone-home-edge")),
    onClose,
  )
  useEffect(() => {
    if (confirmingDelete || editingInstructions) return
    const doc = anchor.ownerDocument
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || doc.querySelector(".agent-option-submenu")) return
      event.preventDefault()
      event.stopPropagation()
      if (openedRef.current) { setOpened(false); configuration.current?.focus() } else { onClose(); anchor.focus() }
    }
    doc.addEventListener("keydown", escape, true)
    return () => { doc.removeEventListener("keydown", escape, true) }
  }, [anchor, onClose, confirmingDelete, editingInstructions])
  // A delete leaves at once and offers Undo (UI-OPTIMISTIC-01) when idle; running work asks first and names what will stop.
  const remove = () => {
    if (running.length > 0) { setOpened(false); controls.close(); setConfirmingDelete(true); return }
    navigator.prompts.deleteAgentWithUndo(target)
    onClose()
  }
  const host = anchor.closest<HTMLElement>(".shell") ?? anchor.ownerDocument.body
  if (confirmingDelete) {
    return (
      <DeleteAgentConfirm
        agentName={agent.name}
        targetId={target.agentId}
        running={running}
        host={host}
        onCancel={() => { onClose(); anchor.focus() }}
        onConfirm={() => { navigator.prompts.deleteAgentWithUndo(target); onClose() }}
      />
    )
  }
  if (editingInstructions) {
    return <AgentInstructionsEditor navigator={navigator} target={target} name={agent.name} host={host} onClose={() => { onClose(); anchor.focus() }} />
  }
  return createPortal(<>
    <div ref={menu} className="provider-menu agent-options-menu agent-row-options-menu room-agent-menu" role="menu" aria-label={`${agent.name} options`}>
      <PhoneSheet back={() => { if (openedRef.current) setOpened(false); else onClose() }} opener={anchor} deferFocus={compact} />
      <div className="agent-option-list">
        <ActionControl action="agent.setting"><MenuRow className="agent-management-option" ref={configuration} role="menuitem" data-action="agent-configuration" aria-haspopup="menu" aria-expanded={opened} autoFocus={!compact} onClick={() => setOpened(true)} onPointerEnter={event => { if (!compact && event.pointerType !== "touch") setOpened(true) }}><span>Configuration</span><Icon name="chevron" /></MenuRow></ActionControl>
        {hide ? <ActionControl action="room.agent_hide"><MenuRow className="agent-management-option" role="menuitem" data-action="hide-agent" onPointerEnter={event => { if (!compact && event.pointerType !== "touch") { setOpened(false); controls.close() } }} onClick={() => { hide(); onClose() }}><span>Hide</span><Icon name="eye-closed" /></MenuRow></ActionControl> : null}
        <ActionControl action="room.agent_delete"><MenuRow className="agent-management-option agent-delete-option" role="menuitem" data-action="delete-agent" onPointerEnter={event => { if (!compact && event.pointerType !== "touch") { setOpened(false); controls.close() } }} onClick={remove}><span>Delete</span><Icon name="trash" /></MenuRow></ActionControl>
      </div>
    </div>
    {opened && configuration.current ? <ConfigurationMenu navigator={navigator} target={target} anchor={configuration.current} reference={submenu} name={agent.name} controls={controls} onBack={() => setOpened(false)} onEditInstructions={() => { controls.close(); setEditingInstructions(true) }} /> : null}
  </>, host)
})

const ConfigurationMenu = memo(function ConfigurationMenu({ navigator, target, anchor, reference, name, controls, onBack, onEditInstructions }: { readonly navigator: Navigator; readonly target: AgentRef; readonly anchor: HTMLElement; readonly reference: React.RefObject<HTMLDivElement | null>; readonly name: string; readonly controls: ReturnType<typeof useAgentSettings>; readonly onBack: () => void; readonly onEditInstructions: () => void }) {
  const compact = useCompact()
  usePlaced(reference, anchor, false)
  useFastTouchTap(reference, compact, ".agent-option-row", ".provider-menu, .agent-option-list")
  return (
    <div ref={reference} className="provider-menu agent-options-menu agent-row-options-menu room-agent-configuration" role="menu" aria-label={`${name} configuration`}>
      <PhoneSheet back={onBack} opener={anchor} deferFocus={compact} />
      <div className="agent-option-list agent-details-option-list"><AgentSettingRows settings={controls} menu /><AgentInstructionsOption navigator={navigator} target={target} onEdit={onEditInstructions} onEnter={controls.close} /><RemoteJobPolicyOption navigator={navigator} kernelId={target.kernelId} scope={{ sessionId: target.sessionId, agentId: target.agentId }} onOpen={controls.close} otherOpen={controls.open !== null} /></div>
      <AgentChoices settings={controls} hover />
    </div>
  )
})

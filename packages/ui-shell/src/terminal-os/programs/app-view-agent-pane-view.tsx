// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Chariox-owned Agent Pane rendered strictly outside the opaque srcdoc App iframe.
// Reads Room/transcript context only through `useResource` and submits prompts only through `useAction`.
// App code never receives transcript state, cannot read or inject prompts, and cannot answer approvals.
import { MenuChoice } from "../../design-system/MenuChoice.js"
import { AppButton } from "../../design-system/AppButton.js"
import { ToolbarButton } from "../../design-system/ToolbarButton.js"
import { memo, useEffect, useMemo, useRef, useState, type CSSProperties, type FormEvent } from "react"
import { createPortal } from "react-dom"
import { roomListResource, roomViewResource, type KernelId, type Navigator } from "@chariox/terminal-domain"
import type { ShellState } from "@chariox/terminal-os-model"

import { useAction } from "../data/use-action.js"
import { useRoomHold } from "../data/use-room-hold.js"
import { useOptionalResource } from "../data/use-resource.js"
import { PaneMarkdown } from "../pane-content.js"
import { ActionControl } from "../action-control.js"
import { Icon } from "../icon.js"
import { useCompact } from "../use-compact.js"
import { useFastTouchTap } from "../use-fast-touch-tap.js"
import { PhoneSheet } from "../phone-sheet.js"
import { useChoiceMenu } from "../use-choice-menu.js"
import { panelResizeKey, usePanelResize } from "../use-panel-resize.js"
import {
  AGENT_PANE_MAX_SIZE,
  AGENT_PANE_MIN_SIZE,
  isAgentPaneVisible,
  type AppAgentPanePlacement,
  type AppAgentPaneState,
} from "./app-view-agent-pane.js"
import { programAgentId } from "./program-room.js"

const emptyRoomParams = { roomId: "" } as const
const PLACEMENT_CHOICES: readonly { readonly value: Exclude<AppAgentPanePlacement, "hidden" | "bottom">; readonly label: string }[] = [
  { value: "left", label: "Left" },
  { value: "right", label: "Right" },
  { value: "floating", label: "Drawer" },
  { value: "inline-prompt", label: "Prompt" },
]

function extractEntryText(value: unknown): string | null {
  if (typeof value === "string") return value
  if (value && typeof value === "object") {
    const record = value as Record<string, unknown>
    if (typeof record.text === "string") return record.text
    if (record.entry && typeof record.entry === "object" && typeof (record.entry as Record<string, unknown>).text === "string") {
      return (record.entry as Record<string, unknown>).text as string
    }
  }
  return null
}

function pickRoomId(shell: ShellState | undefined, kernelId: KernelId, firstListedRoomId: string | null): string | null {
  if (shell && shell.desks.length > 0) {
    let desk = shell.desks[0]
    for (let i = 0; i < shell.desks.length; i++) {
      if (shell.desks[i]!.id === shell.activeDeskId) { desk = shell.desks[i]; break }
    }
    if (desk) {
      let bestRoomId: string | null = null
      let bestZ = -Infinity
      for (let i = 0; i < desk.windows.length; i++) {
        const frame = desk.windows[i]!
        const tabs = frame.tabs
        let active: (typeof frame) | NonNullable<typeof tabs>[number] = frame
        if (tabs && tabs.length > 0) {
          active = tabs[0]!
          for (let j = 0; j < tabs.length; j++) {
            if (tabs[j]!.id === frame.activeTabId) { active = tabs[j]!; break }
          }
        }
        if (active.kind === "room" && active.kernel === kernelId && typeof active.roomId === "string") {
          if (frame.id === desk.focusedWindowId) return active.roomId
          const z = frame.z ?? 0
          if (bestRoomId === null || z > bestZ) {
            bestZ = z
            bestRoomId = active.roomId
          }
        }
      }
      if (bestRoomId !== null) return bestRoomId
    }
  }
  return firstListedRoomId
}

export const AppViewAgentPane = memo(function AppViewAgentPane({
  navigator,
  kernelId,
  shell,
  pane,
  deskActive = true,
  draft: controlledDraft,
  draftRevision: controlledDraftRevision,
  sending: controlledSending,
  onDraftChange,
  onClearSubmittedDraft,
  onSubmitPrompt,
  onSelectPlacement,
  onResize,
  onCollapse,
}: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly shell?: ShellState
  readonly pane: AppAgentPaneState
  readonly deskActive?: boolean
  readonly draft?: string
  readonly draftRevision?: number
  readonly sending?: boolean
  readonly onDraftChange?: (next: string) => void
  readonly onClearSubmittedDraft?: (submittedRevision: number, submittedText: string) => void
  readonly onSubmitPrompt?: (roomId: string, agentId: string, text: string, submittedRevision: number, submittedText: string) => void
  readonly onSelectPlacement: (placement: AppAgentPanePlacement) => void
  readonly onResize: (size: number) => void
  readonly onCollapse: () => void
}) {
  const containerRef = useRef<HTMLElement | null>(null)
  const phone = useCompact()
  const menuTriggerRef = useRef<HTMLButtonElement | null>(null)
  const menuPanelRef = useRef<HTMLDivElement | null>(null)
  const [menuOpen, setMenuOpen] = useState(false)
  const startResize = usePanelResize()
  const [localDraft, setLocalDraft] = useState({ text: "", rev: 0 })
  const draft = controlledDraft ?? localDraft.text
  const draftRevision = controlledDraftRevision ?? localDraft.rev
  const setDraft = (next: string) => {
    if (onDraftChange) onDraftChange(next)
    else setLocalDraft(current => ({ text: next, rev: current.rev + 1 }))
  }
  const clearSubmittedDraft = (submittedRev: number, submittedText: string) => {
    if (onClearSubmittedDraft) {
      onClearSubmittedDraft(submittedRev, submittedText)
    } else if (onDraftChange) {
      if (draft === submittedText) onDraftChange("")
    } else {
      setLocalDraft(current => current.rev === submittedRev && current.text === submittedText ? { text: "", rev: current.rev + 1 } : current)
    }
  }
  const clearSubmittedDraftRef = useRef(clearSubmittedDraft)
  clearSubmittedDraftRef.current = clearSubmittedDraft

  // All kernel reads go strictly through the client data layer (`useResource`); zero polling or connection branching.
  const roomList = useOptionalResource(roomListResource, kernelId, undefined)
  const firstListedRoomId = roomList.state === "data" ? (roomList.data.sessions[0]?.id ?? null) : null
  const roomId = pickRoomId(shell, kernelId, firstListedRoomId)
  // Keep the Room attached and visibly streaming whenever the Agent Pane is shown on an active Desk;
  // release visibility when the Desk goes behind so Room and App Agent Pane transition cleanly together.
  useRoomHold(navigator, kernelId, roomId, deskActive && isAgentPaneVisible(pane))
  const roomParams = useMemo(() => roomId ? { roomId } : emptyRoomParams, [roomId])
  const roomView = useOptionalResource(roomViewResource, roomId ? kernelId : null, roomParams)

  const agents = roomView.state === "data" ? roomView.data.agents : []
  const selectedAgentId = shell ? programAgentId(shell, kernelId) : null
  const activeAgent = (selectedAgentId ? agents.find(agent => agent.id === selectedAgentId) : null) ?? agents[0] ?? null
  const turns = activeAgent && roomView.state === "data" ? (roomView.data.transcripts[activeAgent.id]?.turns ?? []) : []
  const visible = isAgentPaneVisible(pane)

  useEffect(() => {
    if (!visible && menuOpen) setMenuOpen(false)
  }, [visible, menuOpen])

  useChoiceMenu(menuOpen && visible ? menuTriggerRef.current : null, menuPanelRef, () => setMenuOpen(false), pane.placement, "auto", true, true)
  useFastTouchTap(menuPanelRef, phone && menuOpen && visible, 'button[role="menuitemradio"]:not(:disabled)', ".app-view-agent-menu, .agent-option-choices")

  // Prompt submission goes strictly through `useAction` and the user's trusted Chariox navigator; the App has no path here.
  const localSendPrompt = useAction("app-view.agent-prompt", async (text: string, submittedRev: number, submittedText: string) => {
    if (!roomId || !activeAgent || !navigator.prompts) return
    await navigator.prompts.submit(
      { kind: "agent", source: "explicit", agent: { kernelId, sessionId: roomId, agentId: activeAgent.id } },
      text,
      [],
    )
    clearSubmittedDraftRef.current(submittedRev, submittedText)
  })
  const sending = controlledSending ?? localSendPrompt.busy

  // UI Rule 2: Esc and clicking outside collapse the floating drawer (after dismissing the position popup menu first).
  useEffect(() => {
    if (pane.placement !== "floating" || !pane.drawerOpen) return
    const doc = containerRef.current?.ownerDocument
    if (!doc) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        if (menuOpen) return
        event.stopPropagation()
        onCollapse()
      }
    }
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null
      if (!target || !containerRef.current) return
      if (containerRef.current.contains(target)) return
      if (menuPanelRef.current?.contains(target)) return
      if (target instanceof doc.defaultView!.Element && target.closest("[data-action='toggle-app-agent-pane']")) return
      onCollapse()
    }
    doc.addEventListener("keydown", onKeyDown)
    doc.addEventListener("pointerdown", onPointerDown, { passive: true })
    return () => {
      doc.removeEventListener("keydown", onKeyDown)
      doc.removeEventListener("pointerdown", onPointerDown)
    }
  }, [pane.placement, pane.drawerOpen, menuOpen, onCollapse])

  if (!visible) return null

  const submit = (event: FormEvent) => {
    event.preventDefault()
    const trimmed = draft.trim()
    if (!trimmed || !roomId || !activeAgent || sending) return
    if (onSubmitPrompt) onSubmitPrompt(roomId, activeAgent.id, trimmed, draftRevision, draft)
    else void localSendPrompt.run(trimmed, draftRevision, draft)
  }

  const vertical = pane.placement === "bottom" || (phone && (pane.placement === "left" || pane.placement === "right"))
  const beginResize = (event: React.PointerEvent<HTMLDivElement>) => {
    const originX = event.clientX
    const originY = event.clientY
    const startSize = vertical ? containerRef.current?.offsetHeight || pane.size : pane.size
    startResize(event, move => {
      const movement = vertical ? move.clientY - originY : move.clientX - originX
      onResize(startSize + (pane.placement === "left" ? movement : -movement))
    })
  }

  const agentHeading = activeAgent?.name ?? "No agent"
  const promptPlaceholder = activeAgent ? `Ask ${activeAgent.name}…` : "Start a Room to ask an agent…"
  const promptAriaLabel = activeAgent ? `Message ${activeAgent.name}` : "Message agent"

  const positionMenuTrigger = (
    <ActionControl action="panel.width"><ToolbarButton
      ref={menuTriggerRef}
      className="window-action"
      data-action="app-agent-pane-menu"
      label="Agent pane position"
      aria-haspopup="menu"
      aria-expanded={menuOpen}
      onClick={() => setMenuOpen(open => !open)}
    >
      <Icon name="more-vertical" />
    </ToolbarButton></ActionControl>
  )

  const positionMenuPortal = menuOpen && menuTriggerRef.current ? createPortal(
    <div
      ref={menuPanelRef}
      className="provider-menu app-view-agent-menu"
      role="menu"
      aria-label="Agent pane position"
      data-app-agent-pane-menu
    >
      <PhoneSheet back={() => setMenuOpen(false)} opener={menuTriggerRef.current} deferFocus={phone} />
      <div className="agent-option-choices" role="group">
        {PLACEMENT_CHOICES.map(({ value, label }) => {
          const displayLabel = phone && value === "left" ? "Top" : phone && value === "right" ? "Bottom" : label
          return (
            <ActionControl key={value} action="panel.width"><MenuChoice
              role="menuitemradio"
              aria-checked={pane.placement === value}
              className={`${pane.placement === value ? " selected" : ""}`}
              data-agent-pane-choice={value}
              onClick={() => { setMenuOpen(false); onSelectPlacement(value) }}
            >
              <span>{displayLabel}</span>
            </MenuChoice></ActionControl>
          )
        })}
      </div>
    </div>,
    menuTriggerRef.current.closest(".shell") ?? menuTriggerRef.current.ownerDocument.body,
  ) : null

  if (pane.preset === "prompt") {
    return (
      <aside
        ref={containerRef}
        className="app-view-agent-inline-prompt"
        data-app-agent-pane
        data-agent-pane-preset="prompt"
        data-agent-pane-placement={pane.placement}
        aria-label={activeAgent ? `${activeAgent.name} prompt` : "Agent prompt"}
      >
        <form className="app-view-agent-prompt-form" onSubmit={submit}>
          <Icon name="agent" />
          <input
            type="text"
            className="app-view-agent-prompt-input"
            data-app-agent-prompt-input
            value={draft}
            placeholder={promptPlaceholder}
            aria-label={promptAriaLabel}
            onChange={event => setDraft(event.target.value)}
            onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); setDraft("") } }}
          />
          <ActionControl action="agent.continue"><AppButton className="variant-primary" type="submit" data-app-agent-prompt-send disabled={!draft.trim() || !activeAgent || sending}>
            <Icon name="send" />
            <span>Send</span>
          </AppButton></ActionControl>
          {positionMenuTrigger}
          <ActionControl action="panel.open"><ToolbarButton className="window-action" data-action="collapse-app-agent-pane" label="Collapse agent pane" onClick={onCollapse}>
            <Icon name="minus" />
          </ToolbarButton></ActionControl>
        </form>
        {positionMenuPortal}
      </aside>
    )
  }

  const sizeStyle: CSSProperties = vertical
    ? { height: `${pane.size}px` }
    : { width: `${pane.size}px` }


  return (
    <aside
      ref={containerRef}
      className={`agent-pane app-view-agent-pane placement-${pane.placement}`}
      style={sizeStyle}
      data-app-agent-pane
      data-agent-pane-preset={pane.preset}
      data-agent-pane-placement={pane.placement}
      data-agent-pane-size={pane.size}
      aria-label={activeAgent ? `${activeAgent.name} pane` : "Agent pane"}
    >
      {pane.placement !== "floating" ? (
        <div
          className={`app-view-agent-resizer ${vertical ? "horizontal" : "vertical"}`}
          role="separator"
          tabIndex={0}
          aria-label="Resize Agent Pane"
          aria-orientation={vertical ? "horizontal" : "vertical"}
          aria-valuemin={AGENT_PANE_MIN_SIZE}
          aria-valuemax={AGENT_PANE_MAX_SIZE}
          aria-valuenow={pane.size}
          data-app-agent-resizer
          onPointerDown={beginResize}
          onKeyDown={event => {
            const next = panelResizeKey(event, pane.size, AGENT_PANE_MIN_SIZE, AGENT_PANE_MAX_SIZE, 20, vertical)
            if (next !== pane.size) onResize(next)
          }}
        />
      ) : null}
      <div className="app-view-agent-controls">
        <span className={`app-view-agent-title${activeAgent ? "" : " empty"}`} data-app-agent-title>
          <Icon name="agent" />
          <span>{agentHeading}</span>
        </span>
        <div className="app-view-agent-actions">
          {positionMenuTrigger}
          <ActionControl action="panel.open"><ToolbarButton className="window-action" data-action="collapse-app-agent-pane" label="Collapse agent pane" onClick={onCollapse}>
            <Icon name="minus" />
          </ToolbarButton></ActionControl>
        </div>
      </div>
      {positionMenuPortal}
      <div className="app-view-agent-transcript" data-app-agent-transcript>
        {turns.length > 0 ? (
          turns.slice(-6).map((turn, index) => {
            const promptText = extractEntryText(turn.user_prompt)
            const summaryText = extractEntryText(turn.summary)
            return (
              <div key={turn.turn_id || index} className="app-view-agent-turn" data-app-agent-turn>
                {promptText ? <p className="app-view-agent-prompt-line">{promptText}</p> : null}
                {summaryText ? <div className="app-view-agent-summary-line"><PaneMarkdown text={summaryText} /></div> : null}
                <small className="app-view-agent-turn-meta">{activeAgent?.name ?? "Agent"}</small>
              </div>
            )
          })
        ) : (
          <div className="app-view-agent-empty" data-app-agent-empty>
            <small>{activeAgent ? `${activeAgent.name} is ready` : "Start a Room to talk with an agent."}</small>
          </div>
        )}
      </div>
      <form className="app-view-agent-prompt-form" onSubmit={submit}>
        <input
          type="text"
          className="app-view-agent-prompt-input"
          data-app-agent-prompt-input
          value={draft}
          placeholder={promptPlaceholder}
          aria-label={promptAriaLabel}
          onChange={event => setDraft(event.target.value)}
          onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); setDraft("") } }}
        />
        <ActionControl action="agent.continue"><AppButton className="variant-primary" type="submit" data-app-agent-prompt-send disabled={!draft.trim() || !activeAgent || sending}>
          <Icon name="send" />
        </AppButton></ActionControl>
      </form>
    </aside>
  )
})

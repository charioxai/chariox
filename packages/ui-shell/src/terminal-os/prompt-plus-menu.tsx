// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Prompt bar's "+" add menu and its trigger submenus; loads on first open (lazy-surfaces.tsx).
import { memo, useSyncExternalStore, type CSSProperties, type RefObject } from "react"
import { createPortal } from "react-dom"
import type { AgentRef, Navigator } from "@chariox/terminal-domain"
import { askAgentTrigger, createAgentNotificationTrigger, createAgentTrigger, loadAgentNotificationSources } from "./data/agent-trigger-actions.js"
import { Icon } from "./icon.js"
import { AgentTriggerMenu, PromptNotificationSourceMenu } from "./lazy-surfaces.js"
import { PhoneSheet } from "./phone-sheet.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"

export type LeaderNotice = { readonly agent: AgentRef; readonly leader: string; readonly mode: "results" | "every_turn" }

export type PromptPlusTriggerMenu = { readonly kind: "http" | "schedule" | "notifications"; readonly anchor: HTMLButtonElement }

export const PromptPlusMenu = memo(function PromptPlusMenu({
  anchor,
  menuRef,
  inputRef,
  phoneActive,
  plusOrigin,
  triggerMenu,
  setTriggerMenu,
  loading,
  hasCapture,
  hasUsage,
  context,
  agent,
  leaderNotice,
  onLeaderNotice,
  navigator,
  onClose,
  onHidePrompt,
  onAttachFile,
  onCaptureRegion,
  onOpenUsage,
  desktopPromptHidden = false,
  desktopFloating = false,
  onReadAloud,
  onLiveTalk,
}: {
  readonly anchor: HTMLButtonElement
  readonly menuRef: RefObject<HTMLDivElement | null>
  readonly inputRef: RefObject<HTMLTextAreaElement | null>
  readonly phoneActive: boolean
  readonly plusOrigin: "button" | "slash"
  readonly triggerMenu: PromptPlusTriggerMenu | null
  readonly setTriggerMenu: (next: PromptPlusTriggerMenu | null) => void
  readonly loading: boolean
  readonly hasCapture: boolean
  readonly hasUsage: boolean
  readonly context: { readonly label: string; readonly title: string; readonly percent: string } | null
  readonly agent: AgentRef | null
  readonly leaderNotice: LeaderNotice | null
  readonly onLeaderNotice: (choice: LeaderNotice | null) => void
  readonly navigator: Navigator
  readonly onClose: () => void
  readonly onHidePrompt: () => void
  readonly onAttachFile: () => void
  readonly onCaptureRegion: (event: Event) => void
  readonly onOpenUsage: () => void
  readonly desktopPromptHidden?: boolean
  readonly desktopFloating?: boolean
  readonly onReadAloud?: () => void
  readonly onLiveTalk?: () => void
}) {
  useChoiceMenu(!triggerMenu ? anchor : null, menuRef, onClose, null, "auto", plusOrigin !== "slash", false, plusOrigin === "slash" || Boolean(desktopPromptHidden) ? inputRef.current : null)
  useFastTouchTap(menuRef, phoneActive, 'button[role="menuitem"]:not(:disabled)', ".prompt-plus-menu")
  useSyncExternalStore(navigator.prompts.configurationChanges.subscribe, navigator.prompts.configurationChanges.get)
  const leader = agent ? navigator.prompts.configurationSnapshot(agent)?.leader : null
  const selected = agent && leader && leaderNotice?.leader === leader.id && leaderNotice.agent.agentId === agent.agentId &&
    leaderNotice.agent.sessionId === agent.sessionId && leaderNotice.agent.kernelId === agent.kernelId ? leaderNotice.mode : ""
  const shell = anchor.closest(".shell")
  if (!shell) return null
  return (
    <>
      {createPortal(<div ref={menuRef} className="provider-menu prompt-plus-menu" data-prompt-owned="true" data-desktop-floating-menu={desktopFloating ? "true" : undefined} role="menu" aria-label="Add to the prompt">
        <PhoneSheet opener={anchor} back={onClose} deferFocus={phoneActive} />
        {phoneActive ? <button type="button" className="nav-row nav-row-primary" role="menuitem" data-action="hide-prompt" onClick={onHidePrompt}>Hide prompt</button> : null}
        {desktopFloating ? <>
          <button type="button" className="nav-row nav-row-primary" role="menuitem" data-action="floating-menu-read-aloud" onClick={onReadAloud}><Icon name="speaker" /><span>Read aloud</span></button>
          <button type="button" className="nav-row nav-row-primary" role="menuitem" data-action="floating-menu-live-talk" onClick={onLiveTalk}><Icon name="voice" /><span>Live talk</span></button>
        </> : null}
        <button type="button" className="nav-row nav-row-primary" role="menuitem" data-action="attach-file" disabled={loading} onClick={onAttachFile}><Icon name="paperclip" /><span>Add files</span></button>
        {hasCapture ? <button type="button" className="nav-row nav-row-primary" role="menuitem" data-action="capture-region" onClick={event => { onCaptureRegion(event.nativeEvent) }}><Icon name="focus" /><span>Capture region</span></button> : null}
        {hasUsage ? <button type="button" className="nav-row nav-row-primary" role="menuitem" data-action="agent-usage" aria-label={context?.label ?? "Agent usage"} title={context?.title ?? "Agent usage"} onClick={onOpenUsage}><span className="prompt-context-ring" aria-hidden="true" style={{ "--context-used": context?.percent ?? "0%" } as CSSProperties} /><span>{context?.label ?? "Agent usage"}</span></button> : null}
        {agent && leader ? <label className="nav-row prompt-leader-notice">
          <span title={leader.name}>Tell {leader.name}</span>
          <select aria-label={`Tell ${leader.name}`} value={selected} onChange={event => {
            const mode = event.currentTarget.value
            onLeaderNotice(mode === "results" || mode === "every_turn" ? { agent, leader: leader.id, mode } : null)
            onClose()
          }}>
            <option value="">Not</option>
            <option value="results">When there is a result</option>
            <option value="every_turn">After every turn</option>
          </select>
        </label> : null}
        {agent ? <><div className="notification-menu-label">Triggers</div>{([["http", "browser", "HTTP"], ["schedule", "history", "Schedule"], ["notifications", "bell", "Notifications"]] as const).map(([kind, icon, label]) => <button key={kind} type="button" role="menuitem" className="nav-row nav-row-primary" data-action={`${kind}-trigger`} aria-expanded={triggerMenu?.kind === kind} onClick={event => { const target = event.currentTarget; setTriggerMenu(triggerMenu?.kind === kind ? null : { kind, anchor: target }) }}><Icon name={icon} /><span>{label}</span></button>)}</> : null}
      </div>, shell)}
      {triggerMenu?.kind === "notifications" && agent ? <PromptNotificationSourceMenu anchor={triggerMenu.anchor} beside returnFocus={phoneActive ? undefined : plusOrigin === "slash" ? inputRef.current : anchor} close={() => { const returnTo = plusOrigin === "slash" ? inputRef.current : anchor; setTriggerMenu(null); if (!phoneActive) { onClose(); returnTo?.focus() } }} load={() => loadAgentNotificationSources(navigator, agent)} choose={async source => { await createAgentNotificationTrigger(navigator, agent, source); if (phoneActive) onClose() }} navigator={navigator} homeKernel={agent.kernelId} /> : null}
      {triggerMenu && triggerMenu.kind !== "notifications" && agent ? <AgentTriggerMenu key={triggerMenu.kind} kind={triggerMenu.kind} anchor={triggerMenu.anchor} returnFocus={phoneActive ? undefined : plusOrigin === "slash" ? inputRef.current : anchor} agent={agent} ask={value => askAgentTrigger(navigator, agent, value)} create={async value => { await createAgentTrigger(navigator, agent, value); if (phoneActive) onClose() }} close={() => { const returnTo = plusOrigin === "slash" ? inputRef.current : anchor; setTriggerMenu(null); if (!phoneActive) { onClose(); returnTo?.focus() } }} /> : null}
    </>
  )
})

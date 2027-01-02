// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The provider icon in a pane header. Its menu lists the agent's settings and the Archive and Delete actions.
import { memo, useCallback, useEffect, useRef, useState, type ReactNode } from "react"
import { ToolbarButton } from "../design-system/ToolbarButton.js"

import type { AgentRef, Navigator, RoomAgent, RoomSession, RoomTranscript } from "@chariox/terminal-domain"

import type { ReportedSettings } from "./agent-settings.js"
import { DismissWhileLoading, openedSurface } from "./lazy-surfaces.js"
import { ActionControl } from "./action-control.js"
import { ProviderIcon } from "./provider-icon.js"
import { useRoomState, type RoomState } from "./use-room-state.js"
import { withPressStyles } from "./press-ready.js"

type DeleteAgent = Pick<RoomAgent, "name" | "provider"> & Partial<RoomAgent>
type AgentTranscripts = Readonly<Record<string, RoomTranscript>>
type AgentOptionsMenuProps = { readonly ready?: boolean; readonly navigator: Navigator; readonly target: AgentRef; readonly agent: DeleteAgent; readonly transcripts?: AgentTranscripts; readonly trigger: HTMLElement; readonly onClose: () => void }
type SubAgentOptionsMenuProps = { readonly name: string; readonly settings: ReportedSettings; readonly trigger: HTMLElement; readonly onClose: () => void }
const agentOptionsMenuSurface = openedSurface("agent-options-menu.load", withPressStyles(() => import("./agent-options-menu.js")), (module, props: AgentOptionsMenuProps) => <module.AgentOptionsMenuBody {...props} />, () => null, props => <DismissWhileLoading anchor={props.trigger} onClose={props.onClose} />)
const subAgentOptionsMenuSurface = openedSurface("sub-agent-options-menu.load", withPressStyles(() => import("./agent-options-menu.js")), (module, props: SubAgentOptionsMenuProps) => <module.SubAgentOptionsMenuBody {...props} />, () => null, props => <DismissWhileLoading anchor={props.trigger} onClose={props.onClose} />)

const transcriptsOf = (state: RoomState) => state.transcripts
/** The open menu says what a delete would stop, so it follows the Room's conversations; the pane it belongs to need not. */
function OpenAgentMenu({ session, ...menu }: Omit<AgentOptionsMenuProps, "transcripts"> & { readonly session: RoomSession }) {
  return <agentOptionsMenuSurface.Surface {...menu} transcripts={useRoomState(session, transcriptsOf)} />
}

export const AgentConfig = memo(function AgentConfig({ ready = true, agent, session, status, idle = false, deskActive = true, navigator, target }: { readonly ready?: boolean; readonly deskActive?: boolean; readonly navigator: Navigator; readonly target: AgentRef; readonly agent: DeleteAgent; readonly session: RoomSession; readonly status: ReactNode; readonly idle?: boolean }) {
  const trigger = useRef<HTMLButtonElement | null>(null)
  const [menu, setMenu] = useState(false)
  const close = useCallback(() => setMenu(false), [])
  useEffect(() => { if (!deskActive) setMenu(false) }, [deskActive])
  return (
    <span className="agent-config">
      <span className="pane-status" data-idle={idle ? "true" : undefined}>{status}</span>
      <span className="agent-config-details">
        <ActionControl action="agent.setting"><ToolbarButton ref={trigger} className="agent-config-menu-trigger" data-tooltip-shortcut="agentSettings" data-tooltip={`${agent.provider} options`} label={`${agent.provider} options for ${agent.name}`} aria-haspopup="menu" aria-expanded={menu}
          onPointerDown={event => event.stopPropagation()} onClick={() => setMenu(open => !open)}><ProviderIcon provider={agent.provider} /></ToolbarButton></ActionControl>
      </span>
      {menu && deskActive && trigger.current ? <OpenAgentMenu session={session} agent={agent} ready={ready} navigator={navigator} target={target} trigger={trigger.current} onClose={close} /> : null}
    </span>
  )
})

/** A sub-agent's provider icon in its panel's header: the same options as a Room agent's, to read. */
export const SubAgentConfig = memo(function SubAgentConfig({ deskActive = true, name, settings, status, idle = false }: { readonly deskActive?: boolean; readonly name: string; readonly settings: ReportedSettings; readonly status: ReactNode; readonly idle?: boolean }) {
  const trigger = useRef<HTMLButtonElement | null>(null)
  const [menu, setMenu] = useState(false)
  const close = useCallback(() => setMenu(false), [])
  useEffect(() => { if (!deskActive) setMenu(false) }, [deskActive])
  return (
    <span className="agent-config">
      <span className="pane-status" data-idle={idle ? "true" : undefined}>{status}</span>
      <span className="agent-config-details">
        <ActionControl action="agent.setting"><ToolbarButton ref={trigger} className="agent-config-menu-trigger" data-tooltip-shortcut="agentSettings" data-tooltip={`${settings.provider} options`} label={`${settings.provider} options for ${name}`} aria-haspopup="menu" aria-expanded={menu}
          onPointerDown={event => event.stopPropagation()} onClick={() => setMenu(open => !open)}><ProviderIcon provider={settings.provider} /></ToolbarButton></ActionControl>
      </span>
      {menu && deskActive && trigger.current ? <subAgentOptionsMenuSurface.Surface name={name} settings={settings} trigger={trigger.current} onClose={close} /> : null}
    </span>
  )
})

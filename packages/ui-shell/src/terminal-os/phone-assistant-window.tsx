// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useCallback, useLayoutEffect, useRef, useState, type ReactNode } from "react"
import type { AgentStatus, ClientStorage } from "@chariox/terminal-domain"
import { OpenArea } from "../design-system/OpenArea.js"
import { AgentDot } from "./agent-pane.js"
import { ensureHeadStyle, warmHeadStyle } from "./head-style.js"
import { Icon } from "./icon.js"
import { phoneAssistantStyles } from "./phone-assistant-styles.js"
import PhoneFloatingWindow, { type FloatingControls, type FloatingMode } from "./phone-floating-window.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"

warmHeadStyle("phone-assistant", phoneAssistantStyles)

interface Props {
  readonly assistants: readonly { id: string; name: string; room?: string | null; machine: string; status: AgentStatus }[]
  readonly selectedId: string
  readonly storage: ClientStorage
  readonly openSequence: number
  readonly parkSequence?: number
  readonly initialMode?: FloatingMode
  readonly canSwitch?: boolean
  readonly onModeChange?: (mode: FloatingMode) => void
  readonly onSelect: (id: string) => void
  readonly onClose: () => void
  /** Keep the pane mounted, but never mark hidden replies as read. */
  readonly children: (visible: boolean) => ReactNode
}

const stateLabel: Record<AgentStatus, string> = {
  working: "Working", idle: "Idle", waiting: "Waiting for you", error: "Error", unread: "Unread reply", unreachable: "Offline",
}

const AssistantName = memo(function AssistantName({ assistant, showIdle = false }: { readonly assistant: Props["assistants"][number]; readonly showIdle?: boolean }) {
  return <span className="room-agent-primary assistant-name" data-active-dot={assistant.status !== "idle" ? "true" : undefined}>
    {(showIdle || assistant.status !== "idle") && <span className="room-agent-state"><AgentDot status={assistant.status} /></span>}
    <span className="assistant-identity">
      <strong>{assistant.name}</strong>
    </span>
  </span>
})

const SwitchMenu = memo(function SwitchMenu({ anchor, hide, opensUp, assistants, selectedId, onSelect }: {
  readonly anchor: HTMLButtonElement
  readonly hide: () => void
  readonly opensUp: boolean
  readonly assistants: Props["assistants"]
  readonly selectedId: string
  readonly onSelect: (id: string) => void
}) {
  const compact = useCompact()
  const menu = useRef<HTMLDivElement>(null)
  useChoiceMenu(anchor, menu, hide, assistants, opensUp ? "above" : "auto")
  useFastTouchTap(menu, compact, '[role="menuitemradio"]', ".phone-assistant-menu")
  return <div role="menu" aria-label="Assistants" ref={menu} className="phone-assistant-menu">
    {assistants.map(row => <button key={row.id} type="button" role="menuitemradio" aria-checked={row.id === selectedId} aria-description={stateLabel[row.status]}
      onClick={() => { anchor.focus(); hide(); onSelect(row.id) }}>
      <AssistantName assistant={row} showIdle />
    </button>)}
  </div>
})

/** The phone's one floating window, showing the focused assistant. Position belongs to the
 * window; selection and thread state belong to the shared view. */
const PhoneAssistantWindow = memo(function PhoneAssistantWindow({ assistants, selectedId, storage, openSequence, parkSequence = 0, initialMode = "mini", canSwitch = true, onModeChange, onSelect, onClose, children }: Props) {
  const assistant = assistants.find(row => row.id === selectedId)
  const [anchor, setAnchor] = useState<HTMLButtonElement | null>(null)
  const hideMenu = useCallback(() => setAnchor(null), [])
  useLayoutEffect(() => { setAnchor(null) }, [openSequence, parkSequence])

  const present = !!assistant
  const switchButton = useRef<HTMLButtonElement>(null)
  useLayoutEffect(() => {
    if (!present) setAnchor(null)
  }, [present])

  useLayoutEffect(() => {
    ensureHeadStyle(switchButton.current?.ownerDocument, "phone-assistant", phoneAssistantStyles)
  }, [present])

  if (!assistant) return null

  const label = (assistant.room ? `${assistant.name} (${assistant.room})` : assistant.name) + ", " + stateLabel[assistant.status]
  const switcher = ({ tab, full, setMode, setDock }: FloatingControls) => {
    const keyNav = (event: React.KeyboardEvent<HTMLElement>) => {
      if (anchor) return
      switch (event.key) {
        case "ArrowLeft": setMode(tab ? "mini" : "left"); break
        case "ArrowRight": setMode(tab ? "mini" : "right"); break
        case "ArrowDown": if (full) setMode("mini"); else setDock("bottom"); break
        case "ArrowUp": if (!full) setDock("top"); break
        default: return
      }
      event.preventDefault()
      event.stopPropagation()
    }
    if (!canSwitch) {
      return <OpenArea key="switch" ref={switchButton} className="assistant-switch" aria-label={label}
        onClick={() => { if (tab) setMode("mini") }}
        onKeyDown={keyNav}>
        {tab
          ? assistant.status === "idle" ? <Icon name="down" /> : <AgentDot status={assistant.status} />
          : <AssistantName assistant={assistant} />}
      </OpenArea>
    }
    return <button key="switch" ref={switchButton} type="button" className="assistant-switch" aria-label="Switch assistant" aria-haspopup="menu"
      aria-expanded={!!anchor} aria-description={label} onClick={event => setAnchor(anchor ? null : event.currentTarget)}
      onKeyDown={keyNav}>
      {tab
        ? assistant.status === "idle" ? <Icon name="down" /> : <AgentDot status={assistant.status} />
        : <><AssistantName assistant={assistant} /><Icon name="down" /></>}
    </button>
  }

  return (
    <PhoneFloatingWindow name="assistant" storage={storage} className="phone-assistant" label={label} openSequence={openSequence} parkSequence={parkSequence} initialMode={initialMode} onClose={onClose} onModeChange={onModeChange}
      labels={{ close: "Close assistant", maximize: "Maximize assistant", shrink: "Shrink assistant", show: "Show assistant" }}
      title={switcher}
      aside={canSwitch ? (({ full, dock }) => anchor && <SwitchMenu anchor={anchor} hide={hideMenu} opensUp={!full && dock === "bottom"}
        assistants={assistants} selectedId={selectedId} onSelect={onSelect} />) : undefined}
      dismissInner={() => { if (!anchor) return false; hideMenu(); return true }} innerOpen={!!anchor}
      contentClassName="assistant-thread" contentKey={selectedId}>
      {children}
    </PhoneFloatingWindow>
  )
})

export default PhoneAssistantWindow

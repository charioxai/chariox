// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionControl } from "./action-control.js"
import { PhoneLocalButton } from "./phone-local-button.js"
import { PhoneSheet } from "./phone-sheet.js"
import { usePhoneScreenBack } from "./use-phone-screen-back.js"
import { lazy, Suspense, useEffect, Fragment, useLayoutEffect, useRef, useState, type ReactNode } from "react"
import { activeTabForFrame, tabsForFrame, type Desk, type WindowFrame, type WindowTab } from "@chariox/terminal-os-model"
import { PhoneRoomMenu, type RoomMenuVisit } from "./phone-room-menu.js"
import { PhoneWindowSwitcher } from "./phone-window-switcher.js"
import { usePhoneNavigation } from "./use-phone-navigation.js"
import { featureId } from "./programs/open-program.js"
import { windowTitle } from "./window-title.js"
import { Icon } from "./icon.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { PhoneConnectivityPill } from "./kernel-status.js"
import { useSelectedMachine } from "./selected-machine.js"
import type { OutlineKernel, PersonAgentTotals, RoomsState } from "@chariox/terminal-domain"
import { phoneShellStyles } from "./phone-shell-styles.js"
import type { TopBarExtensionItem, TopBarSlotContext } from "./extensions.js"

const PhoneKeyboardHost = lazy(() => import("./phone-keyboard/keyboard-view.js"))

export default function PhoneBar({ desk, name, frame, usage, machine, cameraIndicator, agentPresence, audioIndicator, totals, onDesk, onDesks, onChoose, onStart, onClose, onCloseTab, shortcuts, fullscreen, toggleFullscreen, outline, rooms, startOrigin, topBarRight, topBarSlotContext }: {
  desk: Desk | null; name: string; frame?: WindowFrame; usage: ReactNode; /** The machine chip, the one place that picks the machine. */ machine: ReactNode; cameraIndicator?: ReactNode; agentPresence?: ReactNode; audioIndicator?: ReactNode; totals: PersonAgentTotals
  onDesk: () => void; onDesks: () => void; onChoose: (id: string, tab: string) => void; onStart: () => void
  onCloseTab: (id: string, tab: string) => void; onClose: (id: string) => void; shortcuts: () => void; fullscreen: boolean; toggleFullscreen: () => void
  startOrigin?: { kernel: string; room?: string; project?: string }
  outline?: readonly OutlineKernel[]; rooms: RoomsState
  topBarRight?: readonly TopBarExtensionItem[]
  topBarSlotContext?: TopBarSlotContext
}) {
  const { kernel: selectedMachine } = useSelectedMachine()
  const [menu, setMenu] = useState<"tabs" | "more" | "window" | null>(null)
  const [switcher, setSwitcher] = useState(false)
  const switcherButton = useRef<HTMLButtonElement>(null)
  const returnToSwitcherButton = useRef(false)
  const gesture = useRef<number | null>(null)
  const navigation = usePhoneNavigation(frame, onChoose)
  const tab = frame && activeTabForFrame(frame)
  const visits = useRef(new Map<string, RoomMenuVisit>())
  const visitKey = JSON.stringify([frame?.id, tab?.id])
  const visit = visits.current.get(visitKey) ?? { agents: false, rootTop: 0, top: 0, row: null, opened: false }
  if (frame) visits.current.set(visitKey, visit)
  const fromStart = tab && startOrigin && tab.kernel === startOrigin.kernel && (startOrigin.room ? tab.roomId === startOrigin.room : tab.projectId === startOrigin.project)
  const localBack = navigation.pageBack ?? navigation.serviceBack
  const back = localBack ? () => localBack.click() : visit.opened ? () => { visit.opened = false; setMenu("tabs") } : navigation.back ?? (fromStart ? onStart : undefined)
  const trigger = useRef<HTMLButtonElement | null>(null), panel = useRef<HTMLDivElement>(null)
  const roomMenu = menu === "tabs" && navigation.choices.some(choice => choice.attribute === "data-room-panel")
  // A window that draws its own header (the Browser) hands the shell its actions; the bar then folds the machine, Start and
  // More into one menu so the window's header keeps the width.
  const folded = navigation.actions.length > 0
  // The machine list and the audio list open outside the menu; the menu stays while one is open, so the control that owns it stays mounted.
  useChoiceMenu(menu && !roomMenu ? trigger.current : null, panel, () => { if (!panel.current?.querySelector("[aria-haspopup][aria-expanded=true]")) setMenu(null) })
  const toggle = (kind: NonNullable<typeof menu>, button: HTMLButtonElement) => {
    trigger.current = button
    setMenu(menu === kind ? null : kind)
  }
  const choose = (action: () => void) => { setMenu(null); action() }
  const direct = !navigation.choices.some(choice => choice.tabId || choice.attribute === "data-room-panel") && navigation.choices.find(choice => choice.attribute === "data-phone-service-menu")
  const windowMenu = navigation.choices.length > 0 && !(folded && direct)
  const more = (icon: "menu" | "more-vertical") => <button className={`bar-button ${icon === "menu" ? "phone-fold-trigger" : "phone-more-trigger"}`} data-phone-window-menu={icon === "menu" ? "" : undefined} aria-label="More window actions" aria-haspopup="menu" aria-expanded={menu === "window"} onClick={e => toggle("window", e.currentTarget)}><Icon name={icon} /></button>
  const status = (tab: WindowTab) => tab.kind === "room" ? rooms[String(tab.kernel)]?.rooms.find(room => room.id === tab.roomId)?.status : undefined
  const dismissSwitcher = () => {
    returnToSwitcherButton.current = true
    setSwitcher(false)
  }
  useLayoutEffect(() => {
    if (switcher || !returnToSwitcherButton.current) return
    // The title becomes focusable when the switcher leaves the shell.
    returnToSwitcherButton.current = false
    switcherButton.current?.focus({ preventScroll: true })
  }, [switcher])
  const allWindows = <ActionControl action="window.focus"><button ref={switcherButton} type="button" className="bar-button" disabled={!desk} data-action="window-switcher" aria-label="All windows and Desk" aria-haspopup="dialog" onClick={() => setSwitcher(true)}><Icon name="cascade" /></button></ActionControl>
  return <>
    <style>{phoneShellStyles}</style>
    {agentPresence ? <div className="phone-agent-presence">{agentPresence}</div> : null}
    <PhoneConnectivityPill selected={selectedMachine} outline={outline} chipVisible={!(frame && folded)} />
    {localBack && <WindowPageHistory button={localBack} />}
    {frame ? <div className="phone-controls" data-folded={folded || undefined} inert={switcher && !!desk} role="group" aria-label="Window navigation">
      {windowMenu && <PhoneLocalButton data-phone-local="window-menu" className="bar-button phone-menu-trigger" data-phone-window-menu aria-label="Window menu" aria-haspopup="menu" aria-expanded={menu === "tabs"} onClick={e => { if (direct) { e.currentTarget.focus(); direct.open() } else toggle("tabs", e.currentTarget) }}><Icon name="menu" /></PhoneLocalButton>}
      {folded && more(windowMenu ? "more-vertical" : "menu")}
      <ActionControl action="window.focus"><button ref={switcherButton} type="button" className="phone-window-title" data-action="window-switcher" aria-haspopup="dialog" aria-label={`${windowTitle(frame)}, all windows and Desk`} onClick={() => setSwitcher(true)}>
        <strong>{tab && featureId(tab) === "notifications" ? "Inbox" : windowTitle(frame)}</strong>
      </button></ActionControl>
      {!folded && <div className="phone-status-group">
        {cameraIndicator}
        {audioIndicator}
        {machine}
        <ActionControl action="panel.open"><button type="button" className="bar-button" data-window-start aria-label={`${totals.working} working agents, open Start`} onClick={onStart}><span className="phone-working-count">{totals.working}</span></button></ActionControl>
        {more("more-vertical")}
      </div>}
      <span className="phone-switch-edge" aria-hidden="true"
        onPointerDown={e => { gesture.current = e.clientX; e.currentTarget.setPointerCapture(e.pointerId) }}
        onPointerUp={e => { if (gesture.current !== null && gesture.current - e.clientX > 35) setSwitcher(true); gesture.current = null }}
        onPointerCancel={() => { gesture.current = null }} />
    </div> : <header className="phone-bar" inert={switcher && !!desk} aria-label="System bar">
      <ActionControl action="desk.overview"><button className="bar-button" data-action="desk-overview" aria-label={`Desks, ${name}`} onClick={onDesks}><Icon name="desks" /><span>{name}</span></button></ActionControl>
      {allWindows}{cameraIndicator}{audioIndicator}{machine}{usage}
      <PhoneLocalButton data-phone-local="desk-more" className="bar-button" aria-label="More" aria-haspopup="menu" aria-expanded={menu === "more"} onClick={e => toggle("more", e.currentTarget)}><Icon name="more-vertical" /></PhoneLocalButton>
      {topBarRight && topBarRight.length > 0 && topBarSlotContext
        ? topBarRight.map(item => <Fragment key={item.id}>{item.render(topBarSlotContext)}</Fragment>)
        : null}
    </header>}
    {roomMenu && frame && <PhoneRoomMenu closeTab={id => onCloseTab(frame.id, id)} visit={visit} choices={navigation.choices} close={() => setMenu(null)} />}
    {menu && !roomMenu && <div ref={panel} className="provider-menu phone-bar-menu" role="menu" aria-label={menu === "tabs" ? "Window menu" : "More"}>
      {menu === "tabs" && <PhoneSheet back={() => setMenu(null)} opener={trigger.current} />}
      {menu === "tabs" && frame ? navigation.choices.map(choice => {
        const props = { className: "nav-row", role: "menuitem" as const, "aria-current": choice.selected || undefined, onClick: () => choose(choice.open) }
        return <Fragment key={choice.id}>
          {choice.tabId ? <ActionControl action="tab.select"><button {...props}>{choice.label}</button></ActionControl>
            : choice.attribute === "data-settings-section" ? <ActionControl action="settings.open"><button {...props}>{choice.label}</button></ActionControl>
            : choice.attribute === "data-terminal-tab" ? <ActionControl action="room.terminal"><button {...props}>{choice.label}</button></ActionControl>
            : choice.attribute === "data-machines-tab" ? <ActionControl action="machine.view"><button {...props}>{choice.label}</button></ActionControl>
            : choice.attribute === "data-center-tab" ? <ActionControl action="notifications.view"><button {...props}>{choice.label}</button></ActionControl>
            : choice.attribute === "data-files-view-toggle" ? <ActionControl action="files.view"><button {...props}>{choice.label}</button></ActionControl>
            : choice.attribute === "data-files-tab" ? <ActionControl action="files.tab"><button {...props}>{choice.label}</button></ActionControl>
            : <PhoneLocalButton data-phone-local="window-menu-item" {...props}>{choice.label}</PhoneLocalButton>}
          {choice.tabId && <ActionControl action="tab.close"><button className="nav-row" role="menuitem" onClick={() => choose(() => onCloseTab(frame.id, choice.tabId!))}>Close {choice.label} tab</button></ActionControl>}
        </Fragment>
      }) : menu === "window" ? <>
        {folded && navigation.actions.map(action => <button key={action.label} className="nav-row" role="menuitem" disabled={action.disabled} onClick={() => choose(action.run)}>{action.label}</button>)}
        {navigation.windowActions.map(action => (
          <PhoneLocalButton key={action.id} data-phone-local="window-page-action" className="nav-row" role="menuitem" data-action={action.value} onClick={() => choose(action.open)}>{action.label}</PhoneLocalButton>
        ))}
        {folded && <>
          {cameraIndicator}
          {audioIndicator}
          {machine}
          <button className="nav-row" role="menuitem" data-window-start aria-label={`${totals.working} working agents, open Start`} onClick={() => choose(onStart)}><span>Start</span><span className="phone-working-count">{totals.working}</span></button>
        </>}
        <PhoneLocalButton data-phone-local="window-back" className="nav-row" role="menuitem" data-action="phone-back" disabled={!back} onClick={() => back && choose(back)}>Back</PhoneLocalButton>
        <PhoneLocalButton data-phone-local="window-forward" className="nav-row" role="menuitem" disabled={!navigation.forward} onClick={() => navigation.forward && choose(navigation.forward)}>Forward</PhoneLocalButton>
        <ActionControl action="window.focus"><button className="nav-row" role="menuitem" onClick={() => choose(() => setSwitcher(true))}>All windows and Desk</button></ActionControl>
        {frame && tabsForFrame(frame).length > 1 && tab && <ActionControl action="tab.close"><button className="nav-row" role="menuitem" data-action="phone-close-tab" onClick={() => choose(() => onCloseTab(frame.id, tab.id))}>Close tab</button></ActionControl>}
        {frame && <ActionControl action="window.close"><button className="nav-row" role="menuitem" data-action="phone-close-window" onClick={() => choose(() => onClose(frame.id))}>Close window</button></ActionControl>}
      </> : <>
        <ActionControl action="shortcuts.open"><button className="nav-row" role="menuitem" onClick={() => choose(shortcuts)}>Shortcuts</button></ActionControl>
        {document.fullscreenEnabled && <ActionControl action="shell.fullscreen"><button className="nav-row" role="menuitem" onClick={() => choose(toggleFullscreen)}>{fullscreen ? "Exit full screen" : "Enter full screen"}</button></ActionControl>}
      </>}
    </div>}
    {switcher && desk && <PhoneWindowSwitcher desk={desk} name={name} dismiss={dismissSwitcher} onDesk={() => { setSwitcher(false); onDesk() }}
      onChoose={(id, tab) => { setSwitcher(false); onChoose(id, tab) }} closeWindow={onClose} start={() => { setSwitcher(false); onStart() }} totals={totals} status={status} />}
    <Suspense fallback={null}><PhoneKeyboardHost /></Suspense>
  </>
}

function WindowPageHistory({ button }: { button: HTMLButtonElement }) {
  usePhoneScreenBack(() => button.click())
  useEffect(() => {
    const doc = button.ownerDocument
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || !button.isConnected || button.closest("[inert]") || doc.querySelector("[data-phone-sheet],dialog[open],.phone-bar-menu,.phone-switcher") || doc.activeElement?.closest("[role=menu]")) return
      // Terminal and browser surfaces own Escape, as do an active field and its native picker.
      if ((event.target as Element | null)?.closest?.("input,textarea,select,[contenteditable=true],[data-room-terminal-screen],canvas")) return
      event.preventDefault()
      button.click()
    }
    doc.addEventListener("keydown", escape)
    return () => doc.removeEventListener("keydown", escape)
  }, [button])
  return null
}

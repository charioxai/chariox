// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { BarButton } from "../design-system/BarButton.js"
import { NavRowButton } from "../design-system/NavRowButton.js"
import { ActionControl } from "./action-control.js"
import { PhoneLocalButton } from "./phone-local-button.js"
import { PhoneSheet, loadPhoneSheetControls } from "./phone-sheet.js"
import { ensureHeadStyle, useHeadStyle, warmHeadStyle } from "./head-style.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { usePhoneScreenBack } from "./use-phone-screen-back.js"
import { memo, useCallback, useContext, useEffect, Fragment, useLayoutEffect, useRef, useState, useSyncExternalStore, type ReactNode } from "react"
import { activeTabForFrame, tabsForFrame, visibleDeskWindows, type Desk, type WindowFrame, type WindowTab } from "@chariox/terminal-os-model"
import { PhoneWindowSwitcher, type PhoneWindowSwitcherProps } from "./phone-window-switcher.js"
import { usePhoneNavigation } from "./use-phone-navigation.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { featureId } from "./programs/open-program.js"
import { PhoneKeyboardHost } from "./lazy-surfaces.js"
import { windowTitle } from "./window-title.js"
import { Icon } from "./icon.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { everyMachineAway, phoneTopBarConnectivityState } from "./kernel-status.js"
import { useSelectedMachine } from "./selected-machine.js"
import { LocalDeviceKernelContext } from "./use-dictation.js"
import type { UiPresence } from "./ui-actions/ui-presence.js"
import type { OutlineKernel, PersonAgentTotals, RoomsState, Store } from "@chariox/terminal-domain"
import { phoneShellStyles } from "./phone-shell-styles.js"
export { phoneShellStyles }
import type { TopBarExtensionItem, TopBarSlotContext } from "./extensions.js"
import { outOfReach } from "./out-of-reach.js"
import { isFullscreenAvailable } from "./use-fullscreen.js"

warmHeadStyle("phone-shell", phoneShellStyles)

const emptyRoomsState: RoomsState = {}
const noopSubscribe = () => () => {}

const PhoneBar = memo(function PhoneBar({ desk, name, frame, usage, machine, cameraIndicator, agentPresence, uiPresence, talkNotice, audioIndicator, totals, onDesk, onDesks, onChoose, onStart, onClose, onCloseTab, shortcuts, fullscreen, toggleFullscreen, outline, rooms, roomsStore, startOrigin, topBarRight, topBarSlotContext }: {
  desk: Desk | null; name: string; frame?: WindowFrame; usage: ReactNode; /** The machine chip, the one place that picks the machine. */ machine: ReactNode; cameraIndicator?: ReactNode; agentPresence?: ReactNode; uiPresence?: Store<UiPresence>; talkNotice?: ReactNode; audioIndicator?: ReactNode; totals: PersonAgentTotals
  onDesk: () => void; onDesks: () => void; onChoose: (id: string, tab: string) => void; onStart: () => void
  onCloseTab: (id: string, tab: string) => void; onClose: (id: string) => void; shortcuts: () => void; fullscreen: boolean; toggleFullscreen: () => void
  startOrigin?: { kernel: string; room?: string; project?: string }
  outline?: readonly OutlineKernel[]; rooms?: RoomsState; roomsStore?: Store<RoomsState>
  topBarRight?: readonly TopBarExtensionItem[]
  topBarSlotContext?: TopBarSlotContext
}) {
  const { kernel: selectedMachine } = useSelectedMachine()
  const thisPhone = useContext(LocalDeviceKernelContext)
  const connectivityStatus = phoneTopBarConnectivityState(selectedMachine, outline, thisPhone)
  const agentUsing = useSyncExternalStore(
    uiPresence ? uiPresence.subscribe : noopSubscribe,
    () => (uiPresence ? uiPresence.get().using.length > 0 : false),
  )
  // Row 3065 priority inside the single 44 px phone top bar:
  // 1. Connectivity/restart state (Offline / Reconnecting…) wins in the machine slot;
  // 2. Talk refusal notice (direct answer to a Talk press);
  // 3. Acting agent presence. Never stacked.
  const topNoticeKind = connectivityStatus ? null : talkNotice ? "talk" : agentUsing ? "presence" : null
  const topNoticeNode = topNoticeKind === "talk" ? talkNotice : topNoticeKind === "presence" ? agentPresence : null
  const allUnreachable = everyMachineAway(outline)
  const [menu, setMenu] = useState<"tabs" | "more" | "window" | null>(null)
  const [switcherPhase, setSwitcherPhase] = useState<"closed" | "prewarm" | "open">("closed")
  const switcher = switcherPhase === "open"
  const setSwitcher = useCallback((open: boolean) => setSwitcherPhase(open ? "open" : "closed"), [])
  const switcherButton = useRef<HTMLButtonElement>(null)
  const controlsRef = useRef<HTMLDivElement>(null)
  const barRef = useRef<HTMLElement>(null)
  const prewarmSwitcher = useCallback((target: HTMLElement) => {
    if (target.dataset.action !== "window-switcher") return
    setSwitcherPhase(current => current === "closed" ? "prewarm" : current)
    return () => { setSwitcherPhase(current => current === "prewarm" ? "closed" : current) }
  }, [])
  useFastTouchTap(controlsRef, Boolean(frame), '[data-action="window-switcher"], [data-window-start], [data-phone-window-menu], .phone-more-trigger, [data-machine-chip]', undefined, prewarmSwitcher)
  useFastTouchTap(barRef, !frame, '[data-action="window-switcher"], [data-action="desk-overview"], .bar-button[aria-label="More"], [data-machine-chip]', undefined, prewarmSwitcher)
  const returnToSwitcherButton = useRef(false)
  const gesture = useRef<number | null>(null)
  const navigation = usePhoneNavigation(frame, onChoose)
  const tab = frame && activeTabForFrame(frame)
  const fromStart = tab && startOrigin && tab.kernel === startOrigin.kernel && (startOrigin.room ? tab.roomId === startOrigin.room : tab.projectId === startOrigin.project)
  const localBack = navigation.pageBack ?? navigation.serviceBack
  const back = localBack ? () => localBack.click() : navigation.back ?? (fromStart ? onStart : undefined)
  const trigger = useRef<HTMLButtonElement | null>(null), panel = useRef<HTMLDivElement>(null)
  const roomPanel = navigation.roomPanel
  // A window that draws its own header (the Browser) hands the shell its actions; the bar then folds the machine, Start and
  // More into one menu so the window's header keeps the width. Fold Browser tabs immediately on frame 1 so the title/machine
  // row never flashes before PhoneBrowserPages portals the address bar.
  const folded = navigation.actions.length > 0 || Boolean(tab && featureId(tab) === "browser")
  // The machine list and the audio list open outside the menu; the menu stays while one is open, so the control that owns it stays mounted.
  useChoiceMenu(menu ? trigger.current : null, panel, () => { if (!panel.current?.querySelector("[aria-haspopup][aria-expanded=true]")) setMenu(null) }, null, "auto", true, false, null, () => setMenu(null))
  useFastTouchTap(panel, Boolean(menu), "button.nav-row", ".phone-bar-menu")
  const toggle = (kind: NonNullable<typeof menu>, button: HTMLButtonElement) => {
    trigger.current = button
    setMenu(menu === kind ? null : kind)
  }
  const choose = (action: () => void) => { setMenu(null); action() }
  const direct = !roomPanel && !navigation.choices.some(choice => choice.tabId) && navigation.choices.find(choice => choice.attribute === "data-phone-service-menu")
  const windowMenu = !!roomPanel || (navigation.choices.length > 0 && !(folded && direct))
  // A workflow gets its own menu when its Room is drawn; until then the button is there and opens the window's actions, so nothing moves when the Room comes.
  const earlyMenu = !windowMenu && !folded && tab?.kind === "workflow"
  const more = (icon: "menu" | "more-vertical") => <button className={`bar-button ${icon === "menu" ? "phone-fold-trigger" : "phone-more-trigger"}`} data-phone-window-menu={icon === "menu" ? "" : undefined} aria-label="More window actions" aria-haspopup="menu" aria-expanded={menu === "window"} onClick={e => toggle("window", e.currentTarget)}><Icon name={icon} /></button>
  const dismissSwitcher = useCallback(() => {
    returnToSwitcherButton.current = true
    setSwitcher(false)
  }, [setSwitcher])
  const handleSwitcherDesk = useCallback(() => {
    setSwitcher(false)
    onDesk()
  }, [setSwitcher, onDesk])
  const handleSwitcherChoose = useCallback((id: string, tabId: string) => {
    setSwitcher(false)
    onChoose(id, tabId)
  }, [setSwitcher, onChoose])
  const handleSwitcherStart = useCallback(() => {
    setSwitcher(false)
    onStart()
  }, [setSwitcher, onStart])
  useHeadStyle("phone-shell", phoneShellStyles)
  useEffect(() => {
    // Pre-insert the phone sheet stylesheet and preload controls once at phone mount so the first + / sheet tap never
    // injects a <style> tag or waits for a cold chunk mid-click.
    ensureHeadStyle(document, "phone-work-sheet", phoneWorkSheetStyles)
    void loadPhoneSheetControls().catch(() => {})
  }, [])
  useLayoutEffect(() => {
    if (switcher || !returnToSwitcherButton.current) return
    // The title becomes focusable when the switcher leaves the shell; defer focus to rAF so dismiss avoids synchronous layout (Row 1394).
    returnToSwitcherButton.current = false
    const button = switcherButton.current
    if (!button) return
    const restore = () => {
      if (button.isConnected && !button.closest(outOfReach)) button.focus({ preventScroll: true })
    }
    const view = button.ownerDocument.defaultView
    if (typeof view?.requestAnimationFrame === "function") {
      const frame = view.requestAnimationFrame(restore)
      return () => view.cancelAnimationFrame(frame)
    }
    restore()
  }, [switcher])
  const allWindows = <ActionControl action="window.focus"><button ref={switcherButton} type="button" className="bar-button" disabled={!desk} data-action="window-switcher" aria-label="All windows and Desk" aria-haspopup="dialog" onClick={() => setSwitcher(true)}><Icon name="cascade" /></button></ActionControl>
  const statusGroupRef = useRef<HTMLDivElement>(null)
  const hasStatusGroup = Boolean(frame) && !folded
  const rawTitle = frame ? windowTitle(frame) : ""
  const barTitle = frame
    ? tab && featureId(tab) === "notifications"
      ? "Inbox"
      : tab?.kind === "workflow" && !tab.workflowId
        ? "Workflow"
        : tab?.kind === "environment" && rawTitle.endsWith(" Environment")
          ? `Environment · ${rawTitle.slice(0, -" Environment".length)}`
          : rawTitle
    : ""
  // Only built-in programs carry a fixed name; Rooms, workflows, projects and environments can retitle and stay steady.
  const fixedProgramTitle = Boolean(tab && featureId(tab) !== null)
  useLayoutEffect(() => {
    if (!hasStatusGroup) return
    const group = statusGroupRef.current
    if (!group) return
    const sync = () => {
      if (group.querySelector(".machine-chip[data-connectivity-state='offline']") !== null) {
        if (group.dataset.offline !== "true") group.dataset.offline = "true"
      } else if (group.dataset.offline !== undefined) {
        delete group.dataset.offline
      }
      const tight = group.children.length >= 4 || group.querySelector(".machine-chip[data-connectivity-state]") !== null
      // The title stands before the group, so the bar carries the mark for it.
      for (const [element, mark] of [[group, "shrink"], [group.parentElement, "tight"]] as const) {
        if (!element || (element.dataset[mark] === "true") === tight) continue
        if (tight) element.dataset[mark] = "true"
        else delete element.dataset[mark]
      }
    }
    sync()
    const Observer = group.ownerDocument.defaultView?.MutationObserver
    if (typeof Observer !== "function") return
    const observer = new Observer(sync)
    observer.observe(group, { childList: true, attributes: true, subtree: true, attributeFilter: ["data-connectivity-state"] })
    return () => observer.disconnect()
  }, [hasStatusGroup])
  useLayoutEffect(() => {
    const button = frame ? switcherButton.current : null
    if (!button || !button.classList.contains("phone-window-title")) return
    if (!fixedProgramTitle) {
      button.style.removeProperty("--phone-title-need")
      return
    }
    const label = button.querySelector<HTMLElement>("strong")
    if (!label || label.scrollWidth <= 0) {
      button.style.removeProperty("--phone-title-need")
      return
    }
    let textWidth = label.scrollWidth
    if (typeof button.ownerDocument.createRange === "function") {
      const range = button.ownerDocument.createRange()
      range.selectNodeContents(label)
      textWidth = Math.max(textWidth, range.getBoundingClientRect().width)
    }
    const style = button.ownerDocument.defaultView?.getComputedStyle(button)
    const chrome = style
      ? (parseFloat(style.paddingLeft) || 0) + (parseFloat(style.paddingRight) || 0)
        + (parseFloat(style.borderLeftWidth) || 0) + (parseFloat(style.borderRightWidth) || 0)
      : 0
    button.style.setProperty("--phone-title-need", `${Math.ceil(textWidth + chrome) + 1}px`)
  }, [frame, barTitle, folded, windowMenu, earlyMenu, fixedProgramTitle])
  return <>
    {localBack && <WindowPageHistory button={localBack} />}
    <div className="phone-bar-host" style={{ display: "contents" }}>
    {frame ? <div ref={controlsRef} className="phone-controls" data-folded={folded || undefined} data-fixed-title={fixedProgramTitle ? "true" : undefined} data-has-menu-trigger={windowMenu || earlyMenu ? "true" : undefined} data-phone-top-notice={topNoticeKind ?? undefined} inert={switcher && !!desk} role="group" aria-label="Window navigation">
      {roomPanel ? <ActionControl action="room.panel"><BarButton className="phone-menu-trigger" data-phone-window-menu aria-label={roomPanel.label} aria-expanded={roomPanel.expanded} onClick={e => { e.currentTarget.focus(); roomPanel.button.click() }}><Icon name="menu" /></BarButton></ActionControl>
        : (windowMenu || earlyMenu) && <PhoneLocalButton data-phone-local="window-menu" className="bar-button phone-menu-trigger" data-phone-window-menu aria-label="Window menu" aria-haspopup="menu" aria-expanded={menu === (earlyMenu ? "window" : "tabs")} onClick={e => { if (earlyMenu) toggle("window", e.currentTarget); else if (direct) { e.currentTarget.focus(); direct.open() } else toggle("tabs", e.currentTarget) }}><Icon name="menu" /></PhoneLocalButton>}
      {folded && more(windowMenu ? "more-vertical" : "menu")}
      <ActionControl action="window.focus"><button ref={switcherButton} type="button" className="phone-window-title" data-action="window-switcher" aria-haspopup="dialog" aria-label={`${barTitle}, all windows and Desk`} onClick={() => setSwitcher(true)}>
        <strong>{barTitle}</strong>
      </button></ActionControl>
      {topNoticeNode ? <ActionControl action="window.focus"><button type="button" className="phone-top-notice" data-action="window-switcher" aria-haspopup="dialog" aria-label={`${barTitle}, all windows and Desk`} onClick={() => setSwitcher(true)}>{topNoticeNode}</button></ActionControl> : null}
      {!folded && <div ref={statusGroupRef} className="phone-status-group">
        {cameraIndicator}
        {audioIndicator}
        {machine}
        <ActionControl action="panel.open"><button type="button" className="bar-button" data-window-start aria-label={`${totals.working} working agents, open Start`} onClick={onStart}><span className="phone-working-count" data-unreachable={allUnreachable ? "true" : undefined}>{totals.working}</span></button></ActionControl>
        {more("more-vertical")}
      </div>}
      <span className="phone-switch-edge" aria-hidden="true"
        onPointerDown={e => { gesture.current = e.clientX; e.currentTarget.setPointerCapture(e.pointerId) }}
        onPointerUp={e => { if (gesture.current !== null && gesture.current - e.clientX > 35) setSwitcher(true); gesture.current = null }}
        onPointerCancel={() => { gesture.current = null }} />
    </div> : <header ref={barRef} className="phone-bar" data-phone-top-notice={topNoticeKind ?? undefined} data-has-right-ext={topBarRight && topBarRight.length > 0 && topBarSlotContext ? "true" : undefined} inert={switcher && !!desk} aria-label="System bar">
      <ActionControl action="desk.overview"><button className="bar-button" data-action="desk-overview" aria-label={`Desks, ${name}`} onClick={onDesks}><Icon name="desks" /><span>{name}</span></button></ActionControl>
      {cameraIndicator}{audioIndicator}{machine}{usage}
      {topNoticeNode ? <ActionControl action="desk.overview"><button type="button" className="phone-top-notice" data-action="desk-overview" aria-label={`Desks, ${name}`} onClick={onDesks}>{topNoticeNode}</button></ActionControl> : null}
      {allWindows}
      <PhoneLocalButton data-phone-local="desk-more" className="bar-button" aria-label="More" aria-haspopup="menu" aria-expanded={menu === "more"} onClick={e => toggle("more", e.currentTarget)}><Icon name="more-vertical" /></PhoneLocalButton>
      {topBarRight && topBarRight.length > 0 && topBarSlotContext
        ? topBarRight.map(item => <Fragment key={item.id}>{item.render(topBarSlotContext)}</Fragment>)
        : null}
    </header>}
    </div>
    {menu && <div ref={panel} className="provider-menu phone-bar-menu" role="menu" aria-label={menu === "tabs" ? "Window menu" : "More"}>
      {menu === "tabs" && <PhoneSheet back={() => setMenu(null)} opener={trigger.current} deferFocus />}
      {frame && (menu === "tabs" || menu === "window" && roomPanel) && navigation.choices.map(choice => {
        if (menu === "window" && !choice.tabId && choice.attribute !== "data-workflow-surface") return null
        const props = { className: "nav-row", role: "menuitem" as const, "aria-current": choice.selected || undefined, onClick: () => choose(choice.open) }
        return <Fragment key={choice.id}>
          {choice.tabId ? <ActionControl action="tab.select"><button {...props}>{choice.label}</button></ActionControl>
            : choice.attribute === "data-workflow-surface" ? <ActionControl action="workflow.surface"><NavRowButton role="menuitem" aria-current={choice.selected || undefined} onClick={() => choose(choice.open)}>{choice.label}</NavRowButton></ActionControl>
            : choice.attribute === "data-settings-section" ? <ActionControl action="settings.open"><button {...props}>{choice.label}</button></ActionControl>
            : choice.attribute === "data-terminal-tab" ? <ActionControl action="room.terminal"><button {...props}>{choice.label}</button></ActionControl>
            : choice.attribute === "data-machines-tab" ? <ActionControl action="machine.view"><button {...props}>{choice.label}</button></ActionControl>
            : choice.attribute === "data-center-tab" ? <ActionControl action="notifications.view"><button {...props}>{choice.label}</button></ActionControl>
            : choice.attribute === "data-files-view-toggle" ? <ActionControl action="files.view"><button {...props}>{choice.label}</button></ActionControl>
            : choice.attribute === "data-files-tab" ? <ActionControl action="files.tab"><button {...props}>{choice.label}</button></ActionControl>
            : <PhoneLocalButton data-phone-local="window-menu-item" {...props}>{choice.label}</PhoneLocalButton>}
          {choice.tabId && <ActionControl action="tab.close"><button className="nav-row" role="menuitem" onClick={() => choose(() => onCloseTab(frame.id, choice.tabId!))}>Close {choice.label} tab</button></ActionControl>}
        </Fragment>
      })}
      {menu === "window" ? <>
        {folded && navigation.actions.map(action => <button key={action.label} className="nav-row" role="menuitem" disabled={action.disabled} onClick={() => choose(action.run)}>{action.label}</button>)}
        {navigation.windowActions.map(action => (
          <PhoneLocalButton key={action.id} data-phone-local="window-page-action" className="nav-row" role="menuitem" data-action={action.value} onClick={() => choose(action.open)}>{action.label}</PhoneLocalButton>
        ))}
        {folded && <>
          {cameraIndicator}
          {audioIndicator}
          {machine}
          <button className="nav-row" role="menuitem" data-window-start aria-label={`${totals.working} working agents, open Start`} onClick={() => choose(onStart)}><span>Start</span><span className="phone-working-count" data-unreachable={allUnreachable ? "true" : undefined}>{totals.working}</span></button>
        </>}
        <PhoneLocalButton data-phone-local="window-back" className="nav-row" role="menuitem" data-action="phone-back" disabled={!back} onClick={() => back && choose(back)}>Back</PhoneLocalButton>
        <PhoneLocalButton data-phone-local="window-forward" className="nav-row" role="menuitem" disabled={!navigation.forward} onClick={() => navigation.forward && choose(navigation.forward)}>Forward</PhoneLocalButton>
        <ActionControl action="window.focus"><button className="nav-row" role="menuitem" onClick={() => choose(() => setSwitcher(true))}>All windows and Desk</button></ActionControl>
        {frame && (() => {
          const frameTabs = tabsForFrame(frame)
          const label = tab && featureId(tab) === "notifications" ? "Inbox" : windowTitle(frame).trim()
          if (frameTabs.length > 1 && tab) {
            return <>
              <ActionControl action="tab.close"><button className="nav-row" role="menuitem" data-action="phone-close-tab" onClick={() => choose(() => onCloseTab(frame.id, tab.id))}>{label ? `Close ${label}` : "Close tab"}</button></ActionControl>
              <ActionControl action="window.close"><button className="nav-row" role="menuitem" data-action="phone-close-window" onClick={() => choose(() => onClose(frame.id))}>Close all {frameTabs.length} tabs</button></ActionControl>
            </>
          }
          return <ActionControl action="window.close"><button className="nav-row" role="menuitem" data-action="phone-close-window" onClick={() => choose(() => onClose(frame.id))}>{label ? `Close ${label}` : "Close window"}</button></ActionControl>
        })()}
      </> : menu === "tabs" ? null : <>
        <ActionControl action="shortcuts.open"><button className="nav-row" role="menuitem" onClick={() => choose(shortcuts)}>Shortcuts</button></ActionControl>
        {isFullscreenAvailable() && <ActionControl action="shell.fullscreen"><button className="nav-row" role="menuitem" onClick={() => choose(toggleFullscreen)}>{fullscreen ? "Exit full screen" : "Enter full screen"}</button></ActionControl>}
      </>}
    </div>}
    {switcherPhase !== "closed" && desk && <PhoneSwitcherWithRooms prewarm={switcherPhase === "prewarm"} desk={desk} name={name} dismiss={dismissSwitcher} onDesk={handleSwitcherDesk}
      onChoose={handleSwitcherChoose} closeWindow={onClose} start={handleSwitcherStart} totals={totals} rooms={rooms} roomsStore={roomsStore} />}
    <PhoneKeyboardHost />
  </>
})

const noRoomTabStatus = (_tab: WindowTab): string | undefined => undefined

/** Subscribes to `roomsStore` only when the desk shows a Room tab while the phone window switcher is prewarming or open. */
export const PhoneSwitcherWithRooms = memo(function PhoneSwitcherWithRooms({ rooms, roomsStore, ...props }: Omit<PhoneWindowSwitcherProps, "status"> & { readonly rooms?: RoomsState; readonly roomsStore?: Store<RoomsState> }) {
  const hasRoomTab = visibleDeskWindows(props.desk).some(win => activeTabForFrame(win).kind === "room")
  const liveRooms = useSyncExternalStore(
    hasRoomTab && roomsStore ? roomsStore.subscribe : noopSubscribe,
    () => (hasRoomTab ? (roomsStore ? roomsStore.get() : rooms ?? emptyRoomsState) : emptyRoomsState),
  )
  const status = useCallback(
    (tab: WindowTab) => (hasRoomTab && tab.kind === "room" ? liveRooms[String(tab.kernel)]?.rooms.find(room => room.id === tab.roomId)?.status : undefined),
    [hasRoomTab, liveRooms],
  )
  return <PhoneWindowSwitcher {...props} status={hasRoomTab ? status : noRoomTabStatus} />
})

export default PhoneBar

const WindowPageHistory = memo(function WindowPageHistory({ button }: { button: HTMLButtonElement }) {
  usePhoneScreenBack(() => button.click())
  useHeadStyle("phone-shell", phoneShellStyles)
  useEffect(() => {
    const doc = button.ownerDocument
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || !button.isConnected || button.closest(outOfReach) || doc.querySelector("[data-phone-sheet],dialog[open],.phone-bar-menu,.phone-switcher") || doc.activeElement?.closest("[role=menu]")) return
      // Terminal and browser surfaces own Escape, as do an active field and its native picker.
      if ((event.target as Element | null)?.closest?.("input,textarea,select,[contenteditable=true],[data-room-terminal-screen],canvas")) return
      event.preventDefault()
      button.click()
    }
    doc.addEventListener("keydown", escape)
    return () => doc.removeEventListener("keydown", escape)
  }, [button])
  return null
})

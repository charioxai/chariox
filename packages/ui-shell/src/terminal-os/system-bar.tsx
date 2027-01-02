// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The System bar, the full width of the screen: the dock toggle above the dock, then the Desk's windows by name (a minimized one dimmed; choosing
// it brings it back), then the Desks overview and the shortcut list. When the
// windows no longer fit the bar they collapse into the prototype's
// "Open windows" menu.
import { SteadyTitle } from "../design-system/SteadyTitle.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { cachedViewMarks } from "../platform/os-view-cache-window.js"
import { Fragment, memo, useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react"
import type { TopBarExtensionItem, TopBarSlotContext } from "./extensions.js"
import { loadSystemBarWindowsMenu, SystemBarWindowsMenu } from "./lazy-surfaces.js"

import type { Desk, WindowFrame } from "@chariox/terminal-os-model"
import { activeTabForFrame, observeWindowSwitcherOverflow, visibleDeskWindows } from "@chariox/terminal-os-model"

import type { ClientStorage, KernelId, Navigator, OutlineKernel } from "@chariox/terminal-domain"
import { useOpenRoomActivities } from "./data/use-open-room-activities.js"
import { ProviderUsage } from "./provider-usage.js"
import { MachineChip } from "./machine-chip.js"
import { observeMachineNameRoom } from "./machine-name-room.js"

import { Icon } from "./icon.js"
import { ActionControl } from "./action-control.js"
import { WindowIcon } from "./window-icon.js"
import { windowTitle } from "./window-title.js"

export const SystemBar = memo(function SystemBar({ clock, status, talkNotice, isPoppedOut = () => false, navigator, storage, principal, kernels: outline, desk, onReveal, onClose, onDesks, onShortcuts, deskOverviewOpen, topBarAutoHide, onToggleTopBar, headersHidden, onToggleHeaders, fullscreen, onToggleFullscreen, dockHidden, onToggleDock, updateBadge, windowAudio, hiddenDeskAudio = false, topBarRight, topBarSlotContext }: {
  /** Row 989: the waiting Software Update count of a machine, shown on its row of the machine menu. */
  readonly updateBadge?: ((id: KernelId) => number) | undefined
  /** Row 1264: whether a window on this desk is playing browser audio, with mute action. */
  readonly windowAudio?: ((frameId: string) => { readonly playing: boolean; readonly mute: () => void } | null) | undefined
  /** Row 1264: whether another (hidden) desk is playing browser audio. */
  readonly hiddenDeskAudio?: boolean
  /** Who is using the screen (an agent's UI calls), beside the Desks button. */
  readonly clock: ReactNode
  readonly status?: ReactNode
  readonly talkNotice?: ReactNode
  readonly isPoppedOut?: (frameId: string) => boolean
  /** Optional controls contributed at the far right of the top bar (after Fullscreen). */
  readonly topBarRight?: readonly TopBarExtensionItem[]
  readonly topBarSlotContext?: TopBarSlotContext
  readonly navigator: Navigator
  readonly storage: ClientStorage
  /** Null until the person is known. */
  readonly principal: string | null
  /** The machines the person has: the chip's menu lists them. */
  readonly kernels: readonly OutlineKernel[]
  readonly desk: Desk | null
  readonly onReveal: (windowId: string) => void
  readonly onClose: (windowId: string) => void
  readonly onDesks: () => void
  readonly onShortcuts: () => void
  readonly deskOverviewOpen: boolean
  /** Whether the bar collapses until the pointer asks for it. */
  readonly topBarAutoHide: boolean
  readonly onToggleTopBar: () => void
  /** Whether the window, pane and view headers are hidden to give their height to the content. */
  readonly headersHidden: boolean
  readonly onToggleHeaders: () => void
  readonly fullscreen: boolean
  readonly onToggleFullscreen: () => void
  /** Whether the dock is hidden; its toggle sits first, above the dock. */
  readonly dockHidden: boolean
  readonly onToggleDock: () => void
}) {
  const area = useRef<HTMLDivElement | null>(null)
  const strip = useRef<HTMLElement | null>(null)
  const bar = useRef<HTMLElement | null>(null)
  useLayoutEffect(() => bar.current ? observeMachineNameRoom(bar.current) : undefined, [])
  const [collapsed, setCollapsed] = useState(false)
  const activities = useOpenRoomActivities(navigator, desk)
  const [menuOpen, setMenuOpen] = useState(false)
  useEffect(() => { if (collapsed) void loadSystemBarWindowsMenu() }, [collapsed])
  useEffect(() => {
    const areaNode = area.current, stripNode = strip.current
    const view = areaNode?.ownerDocument.defaultView
    if (!areaNode || !stripNode || !view) return
    return observeWindowSwitcherOverflow({
      area: areaNode,
      strip: stripNode,
      onChange: next => { setCollapsed(next); if (!next) setMenuOpen(false) },
      observeResize: sync => {
        if (!view.ResizeObserver) return
        const observer = new view.ResizeObserver(sync)
        observer.observe(areaNode)
        observer.observe(stripNode)
        return () => observer.disconnect()
      },
      observeContent: sync => {
        const observer = new view.MutationObserver(sync)
        observer.observe(stripNode, { childList: true, subtree: true, characterData: true })
        return () => observer.disconnect()
      },
      requestFrame: sync => { view.requestAnimationFrame(sync) },
    })
  }, [])
  const menuTrigger = useRef<HTMLButtonElement>(null)
  const closeMenu = useCallback(() => setMenuOpen(false), [])
  const topBarAction = topBarAutoHide ? "Keep top bar fixed" : "Let top bar collapse"
  const headersAction = headersHidden ? "Show headers" : "Hide headers"
  const fullscreenAction = fullscreen ? "Exit full screen" : "Enter full screen"
  const dockAction = dockHidden ? "Show dock" : "Hide dock"
  const close = (frame: WindowFrame) => { setMenuOpen(false); onClose(frame.id) }
  const reveal = (frame: WindowFrame) => { setMenuOpen(false); onReveal(frame.id) }
  const [providerMenuOpen, setProviderMenuOpen] = useState(false)
  const visibleWindows = desk ? visibleDeskWindows(desk) : []
  const openWindows = visibleWindows.map(frame => frame.id).join(" ")
  return (
    <header ref={bar} className="system-bar" aria-label="System bar" data-provider-menu-open={providerMenuOpen ? "true" : undefined} {...cachedViewMarks("system-bar", true)}>
      <span className="system-dock-slot"><ActionControl action="dock.hide"><ToolbarButton className="bar-button" data-action="toggle-dock" data-tooltip-shortcut="toggleDock" data-tooltip={dockAction} data-tooltip-placement="bottom" label={dockAction} aria-expanded={!dockHidden} onClick={onToggleDock}><Icon name="panel" /></ToolbarButton></ActionControl></span>
      <div ref={area} className={`system-window-area${collapsed ? " collapsed" : ""}${menuOpen ? " open" : ""}`}>
        <nav ref={strip} className="system-window-strip" aria-label="Open windows">
          {visibleWindows.map(frame => {
            const poppedOut = isPoppedOut(frame.id)
            const focused = desk?.focusedWindowId === frame.id
            const title = windowTitle(frame)
            const tab = activeTabForFrame(frame)
            const activity = activities[frame.id] ?? null
            const audio = windowAudio?.(frame.id) ?? null
            return (
              <div key={frame.id} className={`system-window-reference${focused ? " active" : ""}${poppedOut ? " popped-out" : frame.minimized ? " minimized" : ""}${audio?.playing ? " playing-audio" : ""}`} data-has-reveal="true" data-window-audio={audio?.playing ? "playing" : undefined}>
                <ActionControl action="window.focus"><ToolbarButton className="system-window-reveal" data-action="reveal-window" data-reveal-window={frame.id} data-tooltip={poppedOut ? `${title}, open in browser tab` : title} data-tooltip-overflow=".system-window-label" data-tooltip-icon-only data-tooltip-placement="bottom"
                  label={`${poppedOut ? `${title}, open in browser tab` : frame.minimized ? `${title}, minimized` : title}${activity && activity !== "idle" ? `, ${activity.replace("-", " ")}` : ""}${audio?.playing ? ", playing audio" : ""}`} aria-current={focused ? "true" : undefined} onClick={() => reveal(frame)}>
                  <WindowIcon tab={tab} />
                  <SteadyTitle className="system-window-label" title={title} row={openWindows} />
                  {poppedOut ? <Icon name="popout" className="window-reference-popout" /> : null}
                </ToolbarButton></ActionControl>
                {audio?.playing ? <ToolbarButton className="system-window-audio" data-action="mute-system-window-audio" label={`Mute audio in ${title}`} data-tooltip="Mute audio" data-tooltip-placement="bottom" onClick={() => audio.mute()}><Icon name="speaker" /></ToolbarButton> : null}
                <ActionControl action="window.close"><ToolbarButton className="system-window-close" data-action="close-system-window" data-close-window={frame.id} label={`Close ${title} window`} data-tooltip={`Close ${title}`} data-tooltip-placement="bottom" onClick={() => close(frame)}><Icon name="close" /></ToolbarButton></ActionControl>
              </div>
            )
          })}
        </nav>
        <ActionControl action="window.focus"><ToolbarButton ref={menuTrigger} className={`bar-button window-overflow-button${menuOpen ? " active" : ""}`} data-action="window-switcher" label="Open windows" aria-haspopup="menu" aria-expanded={menuOpen} onPointerEnter={() => { void loadSystemBarWindowsMenu() }} onFocus={() => { void loadSystemBarWindowsMenu() }} onClick={() => setMenuOpen(open => !open)}><Icon name="cascade" /></ToolbarButton></ActionControl>
        {menuOpen && desk && menuTrigger.current ? (
          <SystemBarWindowsMenu anchor={menuTrigger.current} desk={desk} visibleWindows={visibleWindows} activities={activities} isPoppedOut={isPoppedOut} onReveal={reveal} onCloseWindow={close} onClose={closeMenu} />
        ) : null}
      </div>
      <div className="system-bar-notice-slot" data-reload-notice-slot="system-bar">{talkNotice}</div>
      {status}
      <MachineChip navigator={navigator} kernels={outline} desk={desk} {...(updateBadge ? { updateBadge } : {})} />
      <ActionControl action="desk.overview"><ToolbarButton className={`bar-button desks-button${deskOverviewOpen ? " active" : ""}${hiddenDeskAudio ? " has-audio" : ""}`} data-action="desk-overview" data-hidden-desk-audio={hiddenDeskAudio ? "true" : undefined} data-tooltip-shortcut="deskOverview" data-tooltip-placement="bottom" data-tooltip={hiddenDeskAudio ? "Desks · Audio playing on another desk" : "Desks"} label={hiddenDeskAudio ? "Desks, audio playing on another desk" : "Desks"} aria-pressed={deskOverviewOpen} onClick={onDesks}><Icon name="desks" />{hiddenDeskAudio ? <span className="desks-audio-dot" aria-hidden="true" /> : null}</ToolbarButton></ActionControl>
      <span className="system-divider provider-divider" aria-hidden="true" />
      <div className="system-accounts">
        <ProviderUsage navigator={navigator} storage={storage} principal={principal} onOpenChange={setProviderMenuOpen} />
        <span className="system-divider" aria-hidden="true" />
        <ActionControl action="bar.fixed"><ToolbarButton className={`bar-button topbar-pin${topBarAutoHide ? "" : " active pinned"}`} data-action="toggle-topbar" data-tooltip-shortcut="toggleTopBar" data-tooltip-placement="bottom" data-tooltip={topBarAction} label={topBarAction} aria-pressed={!topBarAutoHide} onClick={onToggleTopBar}><Icon name="pin" /></ToolbarButton></ActionControl>
        <ActionControl action="headers.show"><ToolbarButton className={`bar-button${headersHidden ? " active" : ""}`} data-action="toggle-headers" data-tooltip-shortcut="toggleHeaders" data-tooltip-placement="bottom" data-tooltip={headersAction} label={headersAction} aria-pressed={headersHidden} onClick={onToggleHeaders}><Icon name={headersHidden ? "eye" : "eye-closed"} /></ToolbarButton></ActionControl>
        <ActionControl action="shortcuts.open"><ToolbarButton className="bar-button" data-action="shortcut-help" data-tooltip-shortcut="shortcutHelp" data-tooltip-placement="bottom" data-tooltip="Shortcuts" label="Shortcuts" onClick={onShortcuts}><Icon name="keyboard" /></ToolbarButton></ActionControl>
        <ActionControl action="shell.fullscreen"><ToolbarButton className={`bar-button${fullscreen ? " active" : ""}`} data-action="toggle-fullscreen" data-tooltip-shortcut="toggleFullscreen" data-tooltip-placement="bottom" data-tooltip={fullscreenAction} label={fullscreenAction} aria-pressed={fullscreen} onClick={onToggleFullscreen}><Icon name={fullscreen ? "fullscreen-exit" : "maximize"} /></ToolbarButton></ActionControl>
        {clock}
        {topBarRight && topBarRight.length > 0 && topBarSlotContext ? (
          <>
            <span className="system-divider" aria-hidden="true" />
            {topBarRight.map(item => <Fragment key={item.id}>{item.render(topBarSlotContext)}</Fragment>)}
          </>
        ) : null}
      </div>
    </header>
  )
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./press-styles.js"
import { memo, useRef } from "react"
import { createPortal } from "react-dom"
import { ToolbarButton } from "../design-system/ToolbarButton.js"

import { activeTabForFrame, type Desk, type WindowFrame } from "@chariox/terminal-os-model"

import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { WindowIcon } from "./window-icon.js"
import { windowTitle } from "./window-title.js"

/** The System bar's overflow menu when the open windows strip collapses into one button. */
export const SystemBarWindowsMenu = memo(function SystemBarWindowsMenu({ anchor, desk, visibleWindows, activities, isPoppedOut, onReveal, onCloseWindow, onClose }: {
  readonly anchor: HTMLElement
  readonly desk: Desk
  readonly visibleWindows: readonly WindowFrame[]
  readonly activities: Readonly<Record<string, string | null>>
  readonly isPoppedOut: (frameId: string) => boolean
  readonly onReveal: (frame: WindowFrame) => void
  readonly onCloseWindow: (frame: WindowFrame) => void
  readonly onClose: () => void
}) {
  const menu = useRef<HTMLDivElement>(null)
  useChoiceMenu(anchor, menu, onClose)
  const host = anchor.closest(".shell")
  if (!host) return null
  return createPortal(
    <div ref={menu} className="provider-menu window-reference-menu" role="menu" aria-label="Open windows">
      <div className="provider-account-list">
        {visibleWindows.map(frame => {
          const poppedOut = isPoppedOut(frame.id)
          const focused = desk.focusedWindowId === frame.id
          const title = windowTitle(frame)
          const tab = activeTabForFrame(frame)
          const activity = activities[frame.id] ?? null
          return (
            <div key={frame.id} className={`provider-account window-menu-reference${focused ? " active" : ""}`}>
              <ActionControl action="window.focus"><ToolbarButton role="menuitem" className="window-menu-reveal" data-reveal-window={frame.id} label={`${poppedOut ? `${title}, open in browser tab` : frame.minimized ? `${title}, minimized` : title}${activity && activity !== "idle" ? `, ${activity.replace("-", " ")}` : ""}`} onClick={() => onReveal(frame)}>
                <span className="provider-account-copy window-menu-copy"><WindowIcon tab={tab} /><span className="provider-account-name">{title}</span></span>
                <span className="provider-account-usage">{poppedOut ? "Browser tab" : focused ? "Focused" : frame.minimized ? "Minimized" : "Open"}</span>
              </ToolbarButton></ActionControl>
              <ActionControl action="window.close"><ToolbarButton role="menuitem" className="system-window-close" data-action="close-system-window" data-close-window={frame.id} label={`Close ${title} window`} onClick={() => onCloseWindow(frame)}><Icon name="close" /></ToolbarButton></ActionControl>
            </div>
          )
        })}
      </div>
    </div>,
    host,
  )
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared row shell for Room agents, Agents panel rows, and Assistants rows: one NavRowButton with touch press-and-hold, right-click, and hover dots menu trigger.
import type { ButtonHTMLAttributes, ReactNode } from "react"
import { NavRowButton } from "../design-system/NavRowButton.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import type { ShellUiActionName } from "./ui-actions/shell-ui-catalogue.js"
import { useTileLongPress } from "./use-tile-long-press.js"

export function AgentListRow({
  itemClassName,
  itemProps,
  action,
  rowClassName,
  rowProps,
  menuAction,
  menuLabel,
  menuOpen,
  menuTriggerProps,
  onWarm,
  onOpen,
  onMenu,
  children,
}: {
  readonly itemClassName?: string | undefined
  readonly itemProps?: Readonly<Record<string, string | undefined>> | undefined
  readonly action?: ShellUiActionName | undefined
  readonly rowClassName: string
  readonly rowProps: Omit<ButtonHTMLAttributes<HTMLButtonElement>, "type" | "className" | "onClick" | "onPointerDown" | "onPointerMove" | "onPointerUp" | "onPointerCancel" | "onPointerLeave" | "onTouchEnd" | "onContextMenu"> & Readonly<Record<string, unknown>>
  readonly menuAction?: ShellUiActionName | undefined
  readonly menuLabel?: string | undefined
  readonly menuOpen: boolean
  readonly menuTriggerProps?: Readonly<Record<string, string | undefined>> | undefined
  readonly onWarm?: (() => void) | undefined
  readonly onOpen?: (() => void) | undefined
  readonly onMenu?: ((anchor: HTMLElement) => void) | undefined
  readonly children: ReactNode
}) {
  const hasMenu = menuLabel !== undefined
  const longPress = useTileLongPress(({ anchor }) => { if (hasMenu) onMenu?.(anchor) })
  const row = (
    <NavRowButton
      className={rowClassName}
      {...rowProps}
      onPointerEnter={onWarm}
      onPointerDown={event => { onWarm?.(); longPress.onPointerDown(event) }}
      onPointerMove={longPress.onPointerMove}
      onPointerUp={longPress.onPointerUp}
      onPointerCancel={longPress.onPointerCancel}
      onPointerLeave={longPress.onPointerLeave}
      onTouchEnd={longPress.onTouchEnd}
      onContextMenu={hasMenu && onMenu ? longPress.onContextMenu : undefined}
      onClick={event => { if (longPress.consumeClick()) { event.stopPropagation(); return } onOpen?.() }}
    >
      {children}
    </NavRowButton>
  )
  const trigger = hasMenu ? (
    <ToolbarButton
      className="room-agent-menu-trigger"
      data-action="room-agent-menu"
      {...menuTriggerProps}
      label={menuLabel}
      aria-haspopup="menu"
      aria-expanded={menuOpen}
      onPointerDown={event => event.stopPropagation()}
      onClick={event => { event.stopPropagation(); onMenu?.(event.currentTarget) }}
    >
      <Icon name="more-vertical" />
    </ToolbarButton>
  ) : null
  return (
    <div className={`room-agent-item${hasMenu ? " has-agent-menu" : ""}${itemClassName ? ` ${itemClassName}` : ""}${menuOpen ? " menu-open" : ""}`} {...itemProps}>
      {action ? <ActionControl action={action}>{row}</ActionControl> : row}
      {trigger && (menuAction ? <ActionControl action={menuAction}>{trigger}</ActionControl> : trigger)}
    </div>
  )
}

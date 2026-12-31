// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Options menu for one Assistant row in the Agents panel: Set as default, Rename (inline), and Delete.
import { NavRowButton } from "../../design-system/NavRowButton.js"
import { TextField } from "../../design-system/TextField.js"
import { memo, useEffect, useRef, useState } from "react"
import { createPortal } from "react-dom"
import { assistantKey, type PersonAssistantRow } from "@chariox/terminal-domain"
import { Icon } from "../icon.js"
import { cancelPhoneField, PhoneSheet } from "../phone-sheet.js"
import { useChoiceMenu } from "../use-choice-menu.js"
import { useCompact } from "../use-compact.js"
import { useFastTouchTap } from "../use-fast-touch-tap.js"
import "../press-styles.js"

export const AssistantRowMenu = memo(function AssistantRowMenu({
  row,
  anchor,
  isDefault = row.is_default,
  onSetDefault,
  onClearDefault,
  onRename,
  onDelete,
  onClose,
}: {
  readonly row: PersonAssistantRow
  readonly anchor: HTMLElement
  readonly isDefault?: boolean
  readonly onSetDefault?: (key: string) => void
  readonly onClearDefault?: (key: string) => void
  readonly onRename?: (key: string, name: string) => void
  readonly onDelete?: (key: string) => void
  readonly onClose: () => void
}) {
  const key = assistantKey(row)
  const menu = useRef<HTMLDivElement | null>(null)
  const compact = useCompact()
  const [editing, setEditing] = useState(false)
  const editingRef = useRef(editing)
  editingRef.current = editing

  // UI Rule 5: Esc inside the inline rename field cancels only the rename, leaving the menu open.
  useEffect(() => {
    const doc = anchor.ownerDocument
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || !editingRef.current) return
      if (!menu.current?.contains(event.target as Node) && !menu.current?.contains(doc.activeElement)) return
      event.preventDefault()
      event.stopImmediatePropagation()
      setEditing(false)
    }
    doc.addEventListener("keydown", onKeyDown, true)
    return () => doc.removeEventListener("keydown", onKeyDown, true)
  }, [anchor])

  useChoiceMenu(anchor, menu, onClose, editing)
  useFastTouchTap(menu, compact, ".nav-row", ".room-window-settings-menu")

  const host = anchor.closest<HTMLElement>(".shell") ?? anchor.ownerDocument.body
  return createPortal(
    <div
      ref={menu}
      className="session-flyout-panel room-window-settings-menu"
      role="menu"
      aria-label={`${row.name} options`}
      data-assistant-row-menu={key}
    >
      <PhoneSheet back={editing ? () => setEditing(false) : onClose} opener={anchor} deferFocus={compact} />
      {editing ? (
        <form
          className="room-name-form"
          onSubmit={event => {
            event.preventDefault()
            const next = (event.currentTarget.elements.namedItem("name") as HTMLInputElement).value.trim()
            if (next && next !== row.name) onRename?.(key, next)
            onClose()
          }}
        >
          <TextField
            compact
            name="name"
            defaultValue={row.name}
            aria-label="Assistant name"
            data-assistant-rename-input
            data-cancel-field-on-escape
            maxLength={80}
            autoComplete="off"
            autoFocus
            onKeyDown={event => cancelPhoneField(event, () => setEditing(false))}
          />
        </form>
      ) : (
        <>
          {isDefault && onClearDefault ? (
            <NavRowButton
              className="nav-row-primary"
              role="menuitem"
              data-assistant-action="clear-default"
              onClick={() => {
                onClearDefault(key)
                onClose()
              }}
            >
              <Icon name="star" />
              <span>Clear default</span>
            </NavRowButton>
          ) : !isDefault && onSetDefault ? (
            <NavRowButton
              className="nav-row-primary"
              role="menuitem"
              data-assistant-action="set-default"
              onClick={() => {
                onSetDefault(key)
                onClose()
              }}
            >
              <Icon name="star" />
              <span>Set as default</span>
            </NavRowButton>
          ) : null}
          {onRename ? (
            <NavRowButton
              className="nav-row-primary"
              role="menuitem"
              data-assistant-action="rename"
              onClick={() => setEditing(true)}
            >
              <Icon name="edit" />
              <span>Rename</span>
            </NavRowButton>
          ) : null}
          {onDelete ? (
            <NavRowButton
              className="nav-row-primary danger"
              role="menuitem"
              data-assistant-action="delete"
              onClick={() => {
                onDelete(key)
                onClose()
              }}
            >
              <Icon name="trash" />
              <span>Delete</span>
            </NavRowButton>
          ) : null}
        </>
      )}
    </div>,
    host,
  )
})

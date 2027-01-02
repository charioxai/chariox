// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// One text in a conversation. A long press (phone), a right-click or Enter opens its actions: Copy and Delete.
import { memo, useRef, useState, type KeyboardEvent, type MouseEvent, type PointerEvent, type ReactNode } from "react"
import { ActionButton } from "../../../design-system/ActionButton.js"
import { NavRowButton } from "../../../design-system/NavRowButton.js"
import type { SmsMessageRecord } from "@chariox/terminal-domain"
import { DictationMenu } from "../../dictation-menu.js"
import { Overlay } from "../../overlay.js"
import { reportUiError } from "../../ui-error.js"
import { useCompact } from "../../use-compact.js"
import { useTileLongPress } from "../../use-tile-long-press.js"

/** The page's selection when it reaches into `bubble`. */
function selectionIn(bubble: HTMLElement): Selection | null {
  const selection = bubble.ownerDocument.getSelection()
  return selection && !selection.isCollapsed && selection.getRangeAt(0).intersectsNode(bubble) ? selection : null
}

export const MessageBubble = memo(function MessageBubble({ message, newest, disabled, remove, children }: {
  readonly message: SmsMessageRecord
  /** The newest text is the one Tab reaches; the arrow keys go on from there. */
  readonly newest: boolean
  readonly disabled: boolean
  readonly remove: (messageId: string) => void
  readonly children?: ReactNode
}) {
  const compact = useCompact()
  const bubble = useRef<HTMLDivElement>(null)
  const [panel, setPanel] = useState<"menu" | "confirm" | null>(null)
  const close = () => setPanel(null)
  const press = useTileLongPress(() => setPanel("menu"))
  // Words the person marked keep the browser's own menu. Safari on a Mac marks the word under the pointer by
  // itself before the menu event, so what the person marked is what is marked when the button goes down.
  const marked = useRef(false)
  const onPointerDown = (event: PointerEvent<HTMLElement>) => {
    marked.current = selectionIn(event.currentTarget) !== null
    press.onPointerDown(event)
  }
  const onContextMenu = (event: MouseEvent<HTMLElement>) => {
    const selection = selectionIn(event.currentTarget)
    if (selection) {
      if (marked.current) return
      selection.removeAllRanges()
    }
    press.onContextMenu(event)
  }
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (event.key === "Enter") { event.preventDefault(); setPanel("menu"); return }
    const step = event.key === "ArrowUp" ? -1 : event.key === "ArrowDown" ? 1 : 0
    if (!step) return
    const all = [...event.currentTarget.closest("[data-messages-message-list]")?.querySelectorAll<HTMLElement>(".messages-bubble") ?? []]
    const next = all[all.indexOf(event.currentTarget) + step]
    if (next) { event.preventDefault(); next.focus() }
  }
  const copy = () => {
    close()
    const clipboard = bubble.current?.ownerDocument.defaultView?.navigator.clipboard
    void (clipboard ? clipboard.writeText(message.body) : Promise.reject(new Error("This browser does not let Chariox copy.")))
      .catch(error => reportUiError("messages.copy", error))
  }
  return <div className="messages-bubble-wrap" data-message-id={message.message_id} data-direction={message.direction}
    data-state={message.state} data-sent-by={message.sent_by}>
    <div className="messages-bubble" ref={bubble} role="group" tabIndex={newest ? 0 : -1} data-text-locked={message.text_locked} data-menu-open={panel === "menu" || undefined}
      onPointerDown={onPointerDown} onPointerMove={press.onPointerMove} onPointerUp={press.onPointerUp}
      onPointerCancel={press.onPointerCancel} onPointerLeave={press.onPointerLeave} onTouchEnd={press.onTouchEnd}
      onContextMenu={onContextMenu} onKeyDown={onKeyDown}
    >{message.text_locked ? "Locked text" : message.body}</div>
    {children}
    {panel === "menu" && bubble.current && <DictationMenu trigger={bubble.current} label="Message actions" below
      align={message.direction === "inbound" ? "left" : "right"} close={close}>
      {message.text_locked ? null : <NavRowButton className="nav-row-primary" role="menuitem" data-action="messages-copy-message" onClick={copy}>Copy</NavRowButton>}
      <NavRowButton className="nav-row-primary danger" role="menuitem" data-action="messages-delete-message" disabled={disabled}
        onClick={() => { bubble.current?.focus(); setPanel("confirm") }}>Delete</NavRowButton>
    </DictationMenu>}
    {panel === "confirm" && <Overlay label="Delete message" className="app-popup short-sheet" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={close}>
      <div className="app-popup-body">
        <p>Delete this message? This can’t be undone.</p>
        <div className="dialog-actions">
          <ActionButton kind="secondary" data-autofocus data-action="messages-cancel-delete-message" onClick={close}>Cancel</ActionButton>
          <ActionButton kind="danger" data-solid="true" data-action="messages-confirm-delete-message" disabled={disabled}
            onClick={() => { close(); remove(message.message_id) }}>Delete</ActionButton>
        </div>
      </div>
    </Overlay>}
  </div>
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ToolbarButton } from "../../../design-system/ToolbarButton.js"
import { NavRowButton } from "../../../design-system/NavRowButton.js"
import { ActionButton } from "../../../design-system/ActionButton.js"
import { memo, useRef, useState } from "react"
import { DictationMenu } from "../../dictation-menu.js"
import { Icon } from "../../icon.js"
import { Overlay } from "../../overlay.js"
import { useCompact } from "../../use-compact.js"

export const ThreadActions = memo(function ThreadActions({ name, disabled, remove }: {
  readonly name: string
  readonly disabled: boolean
  readonly remove: () => void
}) {
  const compact = useCompact()
  const trigger = useRef<HTMLButtonElement>(null)
  const [panel, setPanel] = useState<"menu" | "confirm" | null>(null)
  const close = () => setPanel(null)
  return <>
    <ToolbarButton className="messages-btn phone-more-trigger" data-action="messages-thread-menu" label="More conversation actions"
      aria-haspopup="menu" aria-expanded={panel === "menu"} disabled={disabled} ref={trigger}
      onClick={() => setPanel(panel ? null : "menu")}><Icon name="more-vertical" /></ToolbarButton>
    {panel === "menu" && trigger.current && <DictationMenu trigger={trigger.current} label="Conversation actions" row close={close}>
      <NavRowButton className="nav-row-primary danger" role="menuitem" data-action="messages-delete-thread"
        onClick={() => { trigger.current?.focus(); setPanel("confirm") }}>Delete conversation</NavRowButton>
    </DictationMenu>}
    {panel === "confirm" && <Overlay label="Delete conversation" className="app-popup short-sheet" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={close}>
      <div className="app-popup-body">
        <p>Delete the conversation with {name}? This can’t be undone.</p>
        <div className="dialog-actions">
          <ActionButton kind="secondary" data-autofocus data-action="messages-cancel-delete" onClick={close}>Cancel</ActionButton>
          <ActionButton kind="danger" data-solid="true" data-action="messages-confirm-delete" disabled={disabled}
            onClick={() => { close(); remove() }}>Delete</ActionButton>
        </div>
      </div>
    </Overlay>}
  </>
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The menus and popups of the Files window. None has a header, a title or a close button: a click outside or Escape closes it.
import { memo, useRef, useState, type ReactNode } from "react"
import { createPortal } from "react-dom"
import type { FileConflict } from "@chariox/terminal-domain"

import { PhoneSheet } from "../../phone-sheet.js"
import { useCompact } from "../../use-compact.js"
import { useFastTouchTap } from "../../use-fast-touch-tap.js"
import { usePhoneScreenBack } from "../../use-phone-screen-back.js"
import { ActionControl } from "../../action-control.js"
import { useChoiceMenu } from "../../use-choice-menu.js"

const hostOf = (anchor: HTMLElement) => anchor.closest(".shell") ?? anchor.ownerDocument.body

export interface MenuItem { readonly id: string; readonly label: string; readonly disabled?: boolean; readonly run: () => void }

/** The menu of an entry, opened where the pointer is: the choices of its toolbar, for the entry or for the folder. */
export const FilesContextMenu = memo(function FilesContextMenu({ host, at, label, items, close }: { readonly host: HTMLElement; readonly at: { readonly x: number; readonly y: number }; readonly label: string; readonly items: readonly MenuItem[]; readonly close: () => void }) {
  const phone = useCompact()
  const opener = useRef(host.ownerDocument.activeElement as HTMLElement | null)
  const [anchor, setAnchor] = useState<HTMLElement | null>(null)
  const panel = useRef<HTMLDivElement>(null)
  useChoiceMenu(anchor, panel, close)
  useFastTouchTap(panel, phone && Boolean(anchor), 'button[role="menuitem"]:not(:disabled)', ".files-menu, .agent-option-choices")
  return createPortal(<>
    <span ref={setAnchor} className="files-menu-anchor" style={{ left: at.x, top: at.y }} />
    {anchor ? <div ref={panel} className="provider-menu files-menu" role="menu" aria-label={label}><PhoneSheet back={close} opener={opener.current} deferFocus={phone} /><div className="agent-option-choices">{items.map(item => <ActionControl key={item.id} action="files.entry"><button type="button" role="menuitem" className="agent-option-choice" data-files-menu={item.id} disabled={item.disabled} onClick={() => { close(); item.run() }}>{item.label}</button></ActionControl>)}</div></div> : null}
  </>, hostOf(host))
})

const conflictChoices: readonly { readonly id: Exclude<FileConflict, "fail">; readonly label: string }[] = [{ id: "replace", label: "Replace" }, { id: "keep_both", label: "Keep both" }, { id: "skip", label: "Skip" }]

/** Asked when a paste or an upload meets a name that is taken; `name` is the entry this answer is for. */
export const FilesConflictPopup = memo(function FilesConflictPopup({ anchor, name, several, choose, close }: { readonly anchor: HTMLElement; readonly name: string; /** More than one entry is waiting for an answer: the person may answer for all of them. */ readonly several: boolean; readonly choose: (choice: Exclude<FileConflict, "fail">, all: boolean) => void; readonly close: () => void }) {
  const phone = useCompact()
  const panel = useRef<HTMLDivElement>(null)
  const [all, setAll] = useState(false)
  useChoiceMenu(anchor, panel, close)
  useFastTouchTap(panel, phone, 'button[role="menuitem"]:not(:disabled), button[role="menuitemcheckbox"]:not(:disabled)', ".files-menu, .agent-option-choices")
  return createPortal(<div ref={panel} className="provider-menu files-menu" role="menu" aria-label={name}>
    <PhoneSheet back={close} opener={anchor} deferFocus={phone} /><span className="files-phone-conflict-name">{name}</span>
    <div className="agent-option-choices">
      {conflictChoices.map(choice => <ActionControl key={choice.id} action="files.conflict"><button type="button" role="menuitem" className="agent-option-choice" data-files-conflict={choice.id} onClick={() => choose(choice.id, all)}>{choice.label}</button></ActionControl>)}
      {several ? <ActionControl action="files.conflict"><button type="button" role="menuitemcheckbox" aria-checked={all} className={`agent-option-choice${all ? " selected" : ""}`} data-files-conflict-all onClick={() => setAll(value => !value)}>Apply to all</button></ActionControl> : null}
    </div>
  </div>, hostOf(anchor))
})

/** A panel hung from a toolbar button. */
export const FilesPanel = memo(function FilesPanel({ anchor, close, revision, sheet = "full", children, ...attributes }: { readonly anchor: HTMLElement; readonly close: () => void; readonly revision: unknown; readonly sheet?: "full" | "content"; readonly children: ReactNode } & Record<`data-${string}`, string | undefined>) {
  const panel = useRef<HTMLDivElement>(null)
  const phone = useCompact()
  useChoiceMenu(anchor, panel, close, revision, "auto", false, true)
  usePhoneScreenBack(phone && sheet === "content" ? close : undefined)
  return createPortal(<div ref={panel} className="provider-menu files-panel" data-files-sheet={sheet === "content" ? "content" : undefined} {...attributes}>{sheet === "full" ? <PhoneSheet back={close} opener={anchor} deferFocus={phone} /> : null}{children}</div>, hostOf(anchor))
})

/** What a drop from another machine would do, at the pointer; it takes no clicks. */
export const FilesDragHint = memo(function FilesDragHint({ host, label, x, y }: { readonly host: HTMLElement; readonly label: string; readonly x: number; readonly y: number }) {
  return createPortal(<div className="files-drag-hint" data-files-drag-hint style={{ left: x + 14, top: y + 14 }}>{label}</div>, hostOf(host))
})

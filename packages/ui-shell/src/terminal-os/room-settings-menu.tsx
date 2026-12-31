// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { NavRowButton } from "../design-system/NavRowButton.js"
import { TextField } from "../design-system/TextField.js"
import { memo, useEffect, useRef, useState } from "react"
import { createPortal } from "react-dom"

import type { RoomChange } from "@chariox/terminal-domain"

import { ActionControl } from "./action-control.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { Icon } from "./icon.js"
import { RemoteJobPolicyOption } from "./remote-job-policy.js"
import type { RoomFavorite, RoomRemoteJobs } from "./room-settings.js"
import "./press-styles.js"

const confirmWindowMs = 2200

export const RoomSettingsMenuBody = memo(function RoomSettingsMenuBody({ title, trigger, change, onClose, initialAction, favorite, remoteJobs, subject = "Room" }: { readonly favorite?: RoomFavorite; readonly remoteJobs?: RoomRemoteJobs; readonly subject?: "Room" | "Workflow"; readonly initialAction?: RoomChange["kind"]; readonly title: string; readonly trigger: HTMLElement; readonly change: (change: RoomChange) => Promise<boolean>; readonly onClose: () => void }) {
  const menu = useRef<HTMLDivElement | null>(null)
  const compact = useCompact()
  const [editing, setEditing] = useState(initialAction === "rename")
  const [armed, setArmed] = useState<"archive" | "delete" | null>(initialAction === "archive" || initialAction === "delete" ? initialAction : null)
  const [busy, setBusy] = useState(false)
  const editingRef = useRef(editing)
  editingRef.current = editing
  // UI Rule 5: Esc inside the inline rename field cancels only the rename, leaving the menu open.
  useEffect(() => {
    const doc = trigger.ownerDocument
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || !editingRef.current || initialAction === "rename") return
      if (!menu.current?.contains(event.target as Node) && !menu.current?.contains(doc.activeElement)) return
      event.preventDefault()
      event.stopImmediatePropagation()
      setEditing(false)
    }
    doc.addEventListener("keydown", onKeyDown, true)
    return () => doc.removeEventListener("keydown", onKeyDown, true)
  }, [trigger, initialAction])
  useChoiceMenu(trigger, menu, onClose, editing)
  useFastTouchTap(menu, compact, ".nav-row", ".room-window-settings-menu")
  useEffect(() => {
    if (!armed) return
    const timer = setTimeout(() => setArmed(null), confirmWindowMs)
    return () => clearTimeout(timer)
  }, [armed])
  const run = async (next: RoomChange) => {
    setBusy(true)
    const changed = await change(next)
    setBusy(false)
    if (changed) onClose()
  }
  const host = trigger.closest<HTMLElement>(".shell") ?? trigger.ownerDocument.body
  const confirmed = (kind: "archive" | "delete") => armed === kind ? void run({ kind }) : setArmed(kind)
  return createPortal(
    <div ref={menu} className="session-flyout-panel room-window-settings-menu" data-remote-jobs={remoteJobs ? true : undefined} role="menu" aria-label={`${title} settings`}>
      {editing ? (
        <form className="room-name-form" onSubmit={event => { event.preventDefault(); const alias = (event.currentTarget.elements.namedItem("alias") as HTMLInputElement).value.trim(); if (alias) void run({ kind: "rename", alias }) }}>
          <TextField compact name="alias" defaultValue={title} aria-label={`${subject} name`} maxLength={80} autoFocus disabled={busy} />
        </form>
      ) : (
        <>
          {favorite ? <ActionControl action="room.star"><NavRowButton className="nav-row-primary" role="menuitem" data-room-settings-action="favorite" aria-pressed={favorite.on} onClick={() => { onClose(); favorite.toggle() }}><Icon name="star" /><span>{favorite.on ? "Remove from favorites" : "Add to favorites"}</span></NavRowButton></ActionControl> : null}
          <ActionControl action="room.rename"><NavRowButton className="nav-row-primary" role="menuitem" data-room-settings-action="edit" onClick={() => setEditing(true)}><Icon name="edit" /><span>Edit name</span></NavRowButton></ActionControl>
          {remoteJobs ? <div className="room-settings-section"><RemoteJobPolicyOption navigator={remoteJobs.navigator} kernelId={remoteJobs.kernelId} scope={{ sessionId: remoteJobs.sessionId }} /></div> : null}
          <ActionControl action="room.archive"><NavRowButton className="nav-row-primary" role="menuitem" data-room-settings-action="archive" disabled={busy || subject === "Workflow"} data-tooltip={subject === "Workflow" ? "This machine does not support archiving workflows." : undefined} onClick={() => confirmed("archive")}><Icon name="archive" /><span>{armed === "archive" ? "Confirm archive" : "Archive"}</span></NavRowButton></ActionControl>
          <ActionControl action="room.delete"><NavRowButton className="nav-row-primary danger" role="menuitem" data-room-settings-action="delete" disabled={busy} onClick={() => confirmed("delete")}><Icon name="trash" /><span>{armed === "delete" ? "Confirm delete" : "Delete"}</span></NavRowButton></ActionControl>
        </>
      )}
    </div>,
    host,
  )
})

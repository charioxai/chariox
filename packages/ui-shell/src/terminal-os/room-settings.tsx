// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The gear at the end of a Room window's footer: Add to (or Remove from) favorites, then Edit name, Archive and Delete, as the
// prototype's footer menu lists them.
// The kernel does the work; archiving and deleting ask twice, as the classic terminal does, so one stray press changes nothing.
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { memo, useCallback, useEffect, useRef, useState } from "react"

import type { KernelId, Navigator, RoomChange } from "@chariox/terminal-domain"

import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { DismissWhileLoading, openedSurface } from "./lazy-surfaces.js"
import { withPressStyles } from "./press-ready.js"

/** The Room's place among the person's favorites: whether it is one, and the star's toggle. */
export type RoomFavorite = { readonly on: boolean; readonly toggle: () => void }

/** The Room's remote-job offload scope, shown in Room settings when the viewer owns the Room. */
export type RoomRemoteJobs = { readonly navigator: Navigator; readonly kernelId: KernelId; readonly sessionId: string }

type RoomSettingsMenuProps = { readonly favorite?: RoomFavorite; readonly remoteJobs?: RoomRemoteJobs; readonly subject?: "Room" | "Workflow"; readonly initialAction?: RoomChange["kind"]; readonly title: string; readonly trigger: HTMLElement; readonly change: (change: RoomChange) => Promise<boolean>; readonly onClose: () => void }
const roomSettingsMenuSurface = openedSurface("room-settings-menu.load", withPressStyles(() => import("./room-settings-menu.js")), (module, props: RoomSettingsMenuProps) => <module.RoomSettingsMenuBody {...props} />, () => null, props => <DismissWhileLoading anchor={props.trigger} onClose={props.onClose} />)
export const RoomSettingsMenu = roomSettingsMenuSurface.Surface

export const RoomSettings = memo(function RoomSettings({ title, change, deskActive, favorite, remoteJobs, subject = "Room" }: { readonly favorite?: RoomFavorite; readonly remoteJobs?: RoomRemoteJobs; readonly deskActive: boolean; readonly title: string; readonly change: (change: RoomChange) => Promise<boolean>; readonly subject?: "Room" | "Workflow" }) {
  const trigger = useRef<HTMLButtonElement | null>(null)
  const [open, setOpen] = useState(false)
  const close = useCallback(() => setOpen(false), [])
  useEffect(() => { if (!deskActive) setOpen(false) }, [deskActive])
  return (
    <>
      <ActionControl action="room.rename"><ToolbarButton ref={trigger} className="pane-action room-footer-settings" data-action="room-settings" data-tooltip={`${subject} settings`} label={`${subject} settings`} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(value => !value)}><Icon name="settings" /></ToolbarButton></ActionControl>
      {open && deskActive && trigger.current ? <RoomSettingsMenu subject={subject} title={title} trigger={trigger.current} change={change} {...(favorite ? { favorite } : {})} {...(remoteJobs ? { remoteJobs } : {})} onClose={close} /> : null}
    </>
  )
})

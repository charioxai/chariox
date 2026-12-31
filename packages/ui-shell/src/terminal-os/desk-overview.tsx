// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Desks overview: every Desk of the person as a small picture of its
// windows. Choosing one switches to it; a Desk is deleted after a confirmation.
import { OpenArea } from "../design-system/OpenArea.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useEffect, useRef, useState } from "react"

import { activeTabForFrame, deskName, desktopLayout, visibleDeskWindows, type Desk, type ShellState } from "@chariox/terminal-os-model"

import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import type { LocatedAudibleSource } from "./browser-audio.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { useWindowPreviews } from "./use-window-previews.js"
import { Overlay } from "./overlay.js"
import { overviewStyles } from "./overview-styles.js"
import { installOverviewStyles } from "./shell-sheets.js"
import { WindowIcon } from "./window-icon.js"
import { windowTitle } from "./window-title.js"
import { useMenuKeys } from "./use-choice-menu.js"
import "./press-styles.js"

installOverviewStyles(overviewStyles)

export const DeskOverview = memo(function DeskOverview({ state, audioSources = [], onMuteDesk, onSwitch, onAdd, onRemove, onClose }: {
  readonly state: ShellState
  readonly audioSources?: readonly LocatedAudibleSource[]
  readonly onMuteDesk?: ((deskId: string) => void) | undefined
  readonly onSwitch: (deskId: string) => void
  readonly onAdd: () => void
  readonly onRemove: (deskId: string) => void
  readonly onClose: () => void
}) {
  const compact = useCompact()
  const grid = useRef<HTMLDivElement | null>(null)
  const [confirming, setConfirming] = useState<string | null>(null)
  const confirmation = useRef<HTMLDivElement>(null)
  useMenuKeys(confirming ? grid.current?.querySelector<HTMLElement>("[data-action='overview-remove-desk'][aria-expanded='true']") ?? null : null, confirmation, () => setConfirming(null), false)
  const prevDeskCount = useRef(state.desks.length)
  // Removing a Desk unmounts the button that had focus; the overlay only focuses on open, so keep focus in the dialog here.
  useEffect(() => {
    const previous = prevDeskCount.current
    prevDeskCount.current = state.desks.length
    if (previous === state.desks.length) return
    const panel = grid.current?.closest("[role='dialog']")
    if (!panel || panel.contains(document.activeElement)) return
    panel.querySelector<HTMLElement>("[data-autofocus]")?.focus({ preventScroll: true })
  }, [state.desks.length])
  useWindowPreviews(grid, state, { defer: compact })
  useFastTouchTap(
    grid,
    compact,
    "[data-action='overview-desk'], [data-action='overview-add-desk'], [data-action='overview-remove-desk'], [data-action='overview-mute-desk'], [data-action='overview-confirm-remove-desk']",
    ".overview-sheet",
  )
  const canDelete = state.desks.length > 1
  return (
    <Overlay label="Desks" className="overview-sheet desk-overview-sheet" layer="desk-overview-overlay window-list-overlay" deferFocus={compact ? "after-transition" : false} onClose={onClose}>
      <div ref={grid} className="overview-grid desk-overview-grid">
        {state.desks.map(desk => {
          const label = deskName(state, desk)
          const current = desk.id === state.activeDeskId
          const visibleCount = visibleDeskWindows(desk).length
          const deskAudio = audioSources.filter(source => source.deskId === desk.id)
          const hasAudio = deskAudio.length > 0
          return (
            <div key={desk.id} className={`window-card desk-card${current ? " focused" : ""}${hasAudio ? " playing-audio" : ""}${confirming === desk.id ? " confirming-delete" : ""}`} data-desk-id={desk.id} data-desk-audio={hasAudio ? "playing" : undefined}>
              <ActionControl action="desk.switch"><button type="button" className="desk-card-preview" data-action="overview-desk" data-desk-id={desk.id} data-active={current} {...(current ? { "data-autofocus": "" } : {})}
                aria-label={`${label}, ${visibleCount === 1 ? "1 window" : `${visibleCount} windows`}${current ? ", current" : ""}${hasAudio ? ", playing audio" : ""}`} onClick={event => { event.currentTarget.blur(); onSwitch(desk.id) }}>
                <DeskPicture desk={desk} />
              </button></ActionControl>
              <span className="desk-card-footer">
                <strong>{label}</strong>
                <span className="desk-card-actions">
                  {hasAudio ? (
                    <button
                      type="button"
                      className="desk-audio-button"
                      data-action="overview-mute-desk"
                      data-desk-id={desk.id}
                      title={`Mute audio on ${label}`}
                      aria-label={`Mute audio on ${label}`}
                      onClick={() => onMuteDesk?.(desk.id)}
                    >
                      <Icon name="speaker" />
                      <span>Mute</span>
                    </button>
                  ) : null}
                  <ActionControl action="desk.remove"><ToolbarButton className="desk-delete-button" data-action="overview-remove-desk" title={canDelete ? `Delete ${label}` : "At least one Desk is required"} label={`Delete ${label}`} aria-expanded={confirming === desk.id} disabled={!canDelete} onClick={() => setConfirming(desk.id)}><Icon name="trash" /></ToolbarButton></ActionControl>
                </span>
              </span>
              <div ref={confirming === desk.id ? confirmation : undefined} className="desk-delete-confirmation" role="alertdialog" aria-label={`Confirm deletion of ${label}`} hidden={confirming !== desk.id}>
                <span><strong>Delete {label}?</strong><small>{desk.windows.length ? `${desk.windows.length} open ${desk.windows.length === 1 ? "window" : "windows"} will also close.` : "This cannot be undone."}</small></span>
                <span className="dialog-actions">
                  <ActionControl action="desk.remove"><ActionButton kind="secondary" onClick={() => setConfirming(null)}>Cancel</ActionButton></ActionControl>
                  <ActionControl action="desk.remove"><ActionButton kind="danger" data-solid="true" data-action="overview-confirm-remove-desk" onClick={() => { setConfirming(null); onRemove(desk.id) }}>Delete</ActionButton></ActionControl>
                </span>
              </div>
            </div>
          )
        })}
        <ActionControl action="desk.add"><OpenArea className="window-card new-window-card desk-new-card" data-action="overview-add-desk" onClick={onAdd}><Icon name="plus" /><strong>New desk</strong></OpenArea></ActionControl>
      </div>
    </Overlay>
  )
})

const DeskPicture = memo(function DeskPicture({ desk }: { readonly desk: Desk }) {
  const layout = desktopLayout(desk, { compact: false })
  const shown = [...layout.tiles, ...layout.floats]
  const frames = new Map<string, Desk["windows"][number]>()
  for (const frame of visibleDeskWindows(desk)) frames.set(frame.id, frame)
  return (
    <span className="desk-preview-surface" aria-hidden="true">
      {shown.flatMap(({ id, rect, z }) => {
        const frame = frames.get(id)
        return frame ? [(
          <span key={id} className="desk-preview-window" data-focused={desk.focusedWindowId === id} style={{ left: `${rect.x * 100}%`, top: `${rect.y * 100}%`, width: `${rect.w * 100}%`, height: `${rect.h * 100}%`, zIndex: z }}>
            <header><WindowIcon tab={activeTabForFrame(frame)} /><strong>{windowTitle(frame)}</strong></header>
            <span className="desk-preview-window-body"><div data-preview-window={frame.id} inert /></span>
          </span>
        )] : []
      })}
      {shown.length === 0 ? <span className="desk-preview-empty">Empty desk</span> : null}
    </span>
  )
})

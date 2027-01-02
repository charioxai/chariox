// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The "Arrange tabs" popover of a window: pick a layout, drag tabs into its slots, apply. Nothing changes in the
// window until Apply.
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useEffect, useMemo, useRef, useState, type PointerEvent as ReactPointerEvent } from "react"

import {
  arrangementGlyph, tabArrangementOf, tabsForFrame,
  type ArrangementGlyph, type WindowFrame, type WindowTab,
} from "@chariox/terminal-os-model"
import {
  arrangementPresets, assignWindowToSlot, makeArrangementDraft, removeWindowFromSlots, resizeCustomArrangement, selectArrangement,
  type Arrangement,
} from "@chariox/terminal-os-model/dist/desk-arrangement.js"

import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { installTabArrangementStyles } from "./shell-sheets.js"
import { tabArrangementStyles } from "./tab-arrangement-styles.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { trackPointerDrag } from "./tab-drag.js"
import { WindowIcon } from "./window-icon.js"
import "./press-styles.js"

installTabArrangementStyles(tabArrangementStyles)

const dragStartDistance = 4
const dropTargets = "[data-tab-arrangement-slot], [data-tab-arrangement-tray]"
const CUSTOM_SIDES = ["left", "right"] as const

const GlyphView = memo(function GlyphView({ glyph }: { readonly glyph: ArrangementGlyph }) {
  if (glyph.kind === "freeform") return <span className="arrangement-glyph freeform" aria-hidden="true"><i /><i /><i /></span>
  if (glyph.kind === "custom") return <span className="arrangement-glyph custom" aria-hidden="true"><i /><i /><i /><i className="arrangement-glyph-add" /></span>
  return (
    <span className={`arrangement-glyph${glyph.columns.length < 2 ? " single-column" : ""}`} aria-hidden="true">
      {glyph.columns.map((rows, column) => <span key={column} style={{ gridTemplateRows: `repeat(${rows}, minmax(0, 1fr))` }}>{Array.from({ length: rows }, (_, row) => <i key={row} />)}</span>)}
    </span>
  )
})

type Over = number | "tray" | null

export const TabArrangementPopover = memo(function TabArrangementPopover({ anchor, frame, onApply, onClose }: { readonly anchor: HTMLElement | null; readonly frame: WindowFrame; readonly onApply: (draft: Arrangement) => void; readonly onClose: () => void }) {
  // Placed and focused from its own element once it is there (its code loads on the first open).
  const panel = useRef<HTMLElement>(null)
  useChoiceMenu(anchor, panel, onClose)
  const tabs = useMemo(() => tabsForFrame(frame), [frame])
  const { tabIds, tabsById } = useMemo(() => {
    const ids = new Array<string>(tabs.length)
    const byId = new Map<string, WindowTab>()
    for (let i = 0; i < tabs.length; i++) {
      const tab = tabs[i]!
      ids[i] = tab.id
      byId.set(tab.id, tab)
    }
    return { tabIds: ids, tabsById: byId }
  }, [tabs])
  const [draft, setDraft] = useState<Arrangement>(() => makeArrangementDraft(tabArrangementOf(frame), tabIds))
  const [dragging, setDragging] = useState<string | null>(null)
  const [over, setOver] = useState<Over>(null)
  const cancelDrag = useRef<(() => void) | null>(null)
  useEffect(() => () => cancelDrag.current?.(), [])

  const tray = useMemo(() => {
    const assigned = new Set(draft.slots)
    const unassigned: WindowTab[] = []
    for (let i = 0; i < tabs.length; i++) {
      const tab = tabs[i]!
      if (!assigned.has(tab.id)) unassigned.push(tab)
    }
    return unassigned
  }, [draft.slots, tabs])
  const overAt = (event: { readonly clientX: number; readonly clientY: number }, doc: Document): Over => {
    const target = doc.elementFromPoint(event.clientX, event.clientY)?.closest<HTMLElement>(dropTargets)
    return target?.dataset.tabArrangementSlot !== undefined ? Number(target.dataset.tabArrangementSlot) : target ? "tray" : null
  }
  const beginDrag = (tabId: string, event: ReactPointerEvent<HTMLElement>) => {
    if (event.button !== 0) return
    event.preventDefault()
    event.stopPropagation()
    cancelDrag.current?.()
    const card = event.currentTarget
    const view = card.ownerDocument.defaultView
    if (!view) return
    const start = { x: event.clientX, y: event.clientY }
    let moved = false
    let target: Over = null
    cancelDrag.current = trackPointerDrag(event.pointerId, move => {
      if (!moved && Math.hypot(move.clientX - start.x, move.clientY - start.y) < dragStartDistance) return
      moved = true
      target = overAt(move, card.ownerDocument)
      setDragging(tabId)
      setOver(target)
    }, end => {
      cancelDrag.current = null
      setDragging(null)
      setOver(null)
      if (!moved || end.type !== "pointerup") return
      const released = end.clientX === undefined || end.clientY === undefined ? target : overAt({ clientX: end.clientX, clientY: end.clientY }, card.ownerDocument) ?? target
      if (typeof released === "number") setDraft(current => assignWindowToSlot(current, tabId, released))
      else if (released === "tray") setDraft(current => removeWindowFromSlots(current, tabId))
    }, view)
  }

  const item = (tab: WindowTab, slot: number | null) => (
    <article key={tab.id} className={`arrangement-window tab-arrangement-item${dragging === tab.id ? " dragging" : ""}`} data-tab-arrangement-item={tab.id} data-tab-arrangement-source-slot={slot ?? undefined} onPointerDown={event => beginDrag(tab.id, event)}>
      <div className="arrangement-window-screen tab-arrangement-preview"><WindowIcon tab={tab} /></div>
      <span className="arrangement-window-title"><WindowIcon tab={tab} /><strong>{String(tab.title ?? tab.id)}</strong></span>
    </article>
  )
  const column = (side: "left" | "right", rows: number, start: number) => (
    <div className="arrangement-column" style={{ gridTemplateRows: `repeat(${rows}, minmax(calc(var(--density-gap) * 6), 1fr))` }} aria-label={`${side} column`}>
      {Array.from({ length: rows }, (_, row) => {
        const index = start + row
        const slotId = draft.slots[index]
        const tab = slotId === undefined || slotId === null ? undefined : tabsById.get(slotId)
        return <div key={index} className={`arrangement-drop-slot${tab ? " occupied" : ""}${over === index ? " drag-over" : ""}`} data-tab-arrangement-slot={index}>{tab ? item(tab, index) : <span>{side} {row + 1}</span>}</div>
      })}
    </div>
  )
  const label = (frame.activeTabId ? tabsById.get(frame.activeTabId)?.title : undefined) ?? frame.id

  return (
    <section ref={panel} className="desk-arrangement-popover tab-arrangement-popover" role="dialog" aria-label={`Arrange tabs in ${String(label)}`} data-tab-arrangement-popover onPointerDown={event => event.stopPropagation()}>
      <div className="arrangement-presets" role="radiogroup" aria-label="Tab arrangement">
        {arrangementPresets.map(preset => {
          const single = preset.id === "freeform"
          const name = single ? "Single tab" : preset.label
          return (
            <ActionControl key={preset.id} action="window.arrange_tabs">
              <button type="button" className={`arrangement-preset${draft.preset === preset.id ? " selected" : ""}`} data-tab-arrangement-preset={preset.id} role="radio" aria-label={name} aria-checked={draft.preset === preset.id} title={name}
                onClick={() => setDraft(current => selectArrangement(current, preset.id, tabIds))}>
                <GlyphView glyph={single ? arrangementGlyph(1, 0, "single") : arrangementGlyph(preset.left, preset.right, preset.id)} />
              </button>
            </ActionControl>
          )
        })}
      </div>
      {draft.preset === "custom" ? (
        <div className="custom-grid-controls">
          {CUSTOM_SIDES.map(side => (
            <span key={side} style={{ display: "contents" }}>
              <span className="custom-grid-label">{side}</span>
              <span className="custom-grid-stepper">
                <ActionControl action="window.arrange_tabs"><ToolbarButton label={`One fewer row on the ${side}`} onClick={() => setDraft(current => resizeCustomArrangement(current, side, current[side] - 1, tabIds))}><Icon name="minus" /></ToolbarButton></ActionControl>
                <output>{draft[side]}</output>
                <ActionControl action="window.arrange_tabs"><ToolbarButton label={`One more row on the ${side}`} onClick={() => setDraft(current => resizeCustomArrangement(current, side, current[side] + 1, tabIds))}><Icon name="plus" /></ToolbarButton></ActionControl>
              </span>
            </span>
          ))}
        </div>
      ) : null}
      {draft.preset === null ? <div key="choose" className="arrangement-start"><strong>Choose an arrangement</strong><span>Each slot becomes a sub-window inside this window.</span></div>
        : draft.preset === "freeform" ? <div key="freeform" className="arrangement-start"><strong>Single tab</strong><span>Return to the regular tabbed window.</span></div>
        : <div className="arrangement-board">{column("left", draft.left, 0)}{column("right", draft.right, draft.left)}</div>}
      <div className={`arrangement-tray${tray.length ? "" : " empty"}${over === "tray" ? " drag-over" : ""}`} data-tab-arrangement-tray>
        <span className="arrangement-tray-label">Unassigned</span>
        <div>{tray.length ? tray.map(tab => item(tab, null)) : <span className="arrangement-tray-empty">All tabs are placed</span>}</div>
      </div>
      <footer className="arrangement-footer">
        <ActionControl action="window.arrange_tabs"><ActionButton kind="secondary" data-action="close-tab-arrangement" onClick={onClose}>Cancel</ActionButton></ActionControl>
        <ActionControl action="window.arrange_tabs"><ActionButton kind="inverted" data-action="apply-tab-arrangement" disabled={draft.preset === null} onClick={() => onApply(draft)}>Apply</ActionButton></ActionControl>
      </footer>
    </section>
  )
})

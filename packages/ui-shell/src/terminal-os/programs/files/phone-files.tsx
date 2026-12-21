// SPDX-License-Identifier: AGPL-3.0-only
import { byteLabel } from "./files-format.js"
import { localDay } from "../../local-time.js"
import { Icon } from "../../icon.js"
import { memo, useLayoutEffect, useRef, type ReactNode } from "react"
import { LoadingMark } from "../../loading-mark.js"
import { useFastTouchTap } from "../../use-fast-touch-tap.js"
import { useServiceHistory } from "../use-service-history.js"
import type { EntryContext } from "./files-entry.js"
import { EntryGlyph } from "./files-entry.js"
import { folderLoading, type FolderRead } from "./use-folders.js"

type Place = { folder: string; active: string | null }

export const PhoneFiles = memo(function PhoneFiles({ folder, active, read, context, viewer, restore }: Place & {
  read: FolderRead; context: EntryContext; viewer: ReactNode; restore: (place: Place) => void
}) {
  const positions = useRef(new Map<string, number>())
  const focusOnReturn = useRef<string | null>(null)
  const list = useRef<HTMLDivElement>(null)
  // Only fast-tap entry open buttons; row menu buttons read pointer clientX/clientY to position their menu.
  useFastTouchTap(list, !active, "button[data-files-entry]", ".phone-files-list")
  const { back, forward } = useServiceHistory({ folder, active }, (a, b) => a.folder === b.folder && a.active === b.active, place => {
    focusOnReturn.current = place.active ? null : active ?? folder
    restore(place)
  })
  useLayoutEffect(() => {
    if (active || !list.current) return
    list.current.scrollTop = positions.current.get(folder) ?? 0
    const path = focusOnReturn.current
    if (path) {
      const row = [...list.current.querySelectorAll<HTMLButtonElement>("[data-files-entry]")].find(button => button.dataset.filesEntry === path)
      if (row) { row.focus({ preventScroll: true }); focusOnReturn.current = null }
    }
  }, [folder, active, read.listing])
  return <div data-phone-files>
    <span hidden data-phone-service-subtitle>{active ?? folder}</span>
    <button hidden type="button" data-phone-service-back disabled={!back} onClick={back}>Back</button>
    <button hidden type="button" data-phone-service-forward disabled={!forward} onClick={forward}>Forward</button>
    <div hidden={!!active} className="phone-files-list" ref={list} onScroll={e => { if (!active) positions.current.set(folder, e.currentTarget.scrollTop) }}>
      {read.listing?.entries.map(entry => <div key={entry.path} className="phone-file-row">
        <button type="button" data-files-entry={entry.path} data-files-kind={entry.kind} aria-pressed={context.selected.has(entry.path)} aria-selected={context.selected.has(entry.path)} data-files-dimmed={context.cut.has(entry.path) ? "" : undefined} onClick={() => context.open(entry)}><EntryGlyph entry={entry} />
          <span>{entry.name}</span>
          {entry.kind === "file" ? <small>{byteLabel(entry.size)}</small> : entry.modifiedMs !== null && <small>{localDay(entry.modifiedMs)}</small>}
        </button>
        <button type="button" aria-label={`Actions for ${entry.name}`} onClick={e => context.menu(entry, e.clientX, e.clientY)}><Icon name="more-vertical" /></button>
      </div>)}
      {folderLoading(read) && <LoadingMark />}
      {!read.listing && read.refusal && <p role="alert">{read.refusal}</p>}
    </div>
    {active && <div className="files-viewer-pane">{viewer}</div>}
  </div>
})

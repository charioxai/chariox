// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { MenuChoice } from "../../design-system/MenuChoice.js"
import { ToolbarButton } from "../../design-system/ToolbarButton.js"
import { Fragment, createContext, memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react"
import { createPortal } from "react-dom"
import { dateAndClockTime, type OutlineKernel, type VaultEntry } from "@chariox/terminal-domain"
import { DataTable, type DataTableColumn } from "../data-table.js"
import { PhoneSheet } from "../phone-sheet.js"
import { Overlay } from "../overlay.js"
import { useCompact } from "../use-compact.js"
import { useFastTouchTap } from "../use-fast-touch-tap.js"
import { Icon } from "../icon.js"
import { useChoiceMenu } from "../use-choice-menu.js"
import { vaultUseDisplay } from "./vault-use-display.js"

export type VaultEntryAction = "details" | "activity" | "replace" | "delete"
const date = (value: number | null) => value === null ? "—" : dateAndClockTime(value)

const RowActions = memo(function RowActions({ entry, choose }: { readonly entry: VaultEntry; readonly choose: (action: VaultEntryAction) => void }) {
  const compact = useCompact()
  const trigger = useRef<HTMLButtonElement>(null), panel = useRef<HTMLDivElement>(null)
  const [open, setOpen] = useState(false)
  useChoiceMenu(open ? trigger.current : null, panel, () => setOpen(false))
  useFastTouchTap(panel, compact && open, 'button[role="menuitem"]:not(:disabled)', ".vault-row-actions, .agent-option-choices")
  return <>
    <ToolbarButton ref={trigger} className="window-action" data-vault-menu={entry.id} label={`Actions for ${entry.name}`} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(value => !value)}><Icon name="more-vertical" /></ToolbarButton>
    {open && trigger.current ? createPortal(<div ref={panel} className="provider-menu vault-row-actions" role="menu" aria-label={`Actions for ${entry.name}`}><PhoneSheet back={() => setOpen(false)} opener={trigger.current} deferFocus={compact} /><div className="agent-option-choices">{(entry.unreadable ? ["replace", "delete"] as const : entry.paymentCard || entry.wifiSsid ? ["activity", "delete"] as const : ["activity", "replace", "delete"] as const).map(action => <MenuChoice key={action} role="menuitem" className={`${action === "delete" ? " vault-danger" : ""}`} data-vault-entry-action={action} disabled={action === "replace" && !entry.unreadable && !entry.vaultKey && !entry.ownerCreated} onClick={() => { setOpen(false); choose(action) }}>{action === "activity" ? "Activity" : action === "replace" ? "Replace" : "Delete"}</MenuChoice>)}</div></div>, trigger.current.closest(".shell") ?? trigger.current.ownerDocument.body) : null}
  </>
})

const reducedMotion = () => typeof window.matchMedia === "function" && window.matchMedia("(prefers-reduced-motion: reduce)").matches

/** The nearest ancestor that scrolls up and down, which is what keeps a row in place when the rows around it change height. */
function scrollParent(element: HTMLElement): HTMLElement | null {
  for (let parent = element.parentElement; parent; parent = parent.parentElement) {
    if (/auto|scroll/.test(window.getComputedStyle(parent).overflowY) && parent.scrollHeight > parent.clientHeight) return parent
  }
  return null
}

/** Whether the detail's row is still open: a closing row stays drawn while it shrinks, but nothing in it may keep a saved value showing. */
export const DetailOpen = createContext(true)

/** The row under an entry: it grows from nothing when it opens and shrinks back when another entry takes its place, then leaves. */
const DetailRow = memo(function DetailRow({ open, onGone, children }: { readonly open: boolean; readonly onGone: () => void; readonly children: ReactNode }) {
  const [grown, setGrown] = useState(false)
  useEffect(() => {
    if (open) { const frame = window.requestAnimationFrame(() => setGrown(true)); return () => window.cancelAnimationFrame(frame) }
    setGrown(false)
  }, [open])
  return <tr className="vault-detail-row" data-vault-detail-row data-state={open ? "open" : "closing"}><td colSpan={7}><div className={`vault-expand${grown ? " grown" : ""}`} onTransitionEnd={event => { if (event.target === event.currentTarget && !open) onGone() }}><div className="vault-expand-clip"><DetailOpen.Provider value={open}>{children}</DetailOpen.Provider></div></div></td></tr>
})

export const VaultSecretTable = memo(function VaultSecretTable({ entries, kernel, expanded, choose, newRow, detail, close }: { readonly close: () => void; readonly newRow?: ReactNode; readonly entries: readonly VaultEntry[]; readonly kernel: OutlineKernel; /** The entry whose detail is open under its row; choosing it again closes it. */ readonly expanded: string | null; readonly choose: (id: string, action: VaultEntryAction) => void; readonly detail: (entry: VaultEntry) => ReactNode }) {
  const phone = useCompact()
  const selected = entries.find(entry => entry.id === expanded)
  // The entry that was open until the last click keeps its row until it has shrunk away.
  const [closing, setClosing] = useState<string | null>(null)
  const [seen, setSeen] = useState(expanded)
  if (seen !== expanded) { setSeen(expanded); if (!phone && seen && !reducedMotion()) setClosing(seen) }
  const scroller = useRef<HTMLDivElement>(null)
  const anchor = useRef<{ readonly id: string; readonly top: number } | null>(null)
  const nameButton = (id: string) => [...(scroller.current?.querySelectorAll<HTMLElement>("[data-vault-entry]") ?? [])].find(button => button.dataset.vaultEntry === id)
  // The chosen row keeps its place on screen while the row above it shrinks or the one under it grows: whatever scrolls the list follows it.
  // A size observer runs after each frame's layout and before its paint, so no frame shows the row displaced.
  useLayoutEffect(() => {
    const held = anchor.current
    if (!held || phone) { anchor.current = null; return }
    let cachedRow: HTMLElement | null = null
    let cachedParent: HTMLElement | null = null
    const follow = () => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden") return
      if (!cachedRow?.isConnected) {
        cachedRow = nameButton(held.id) ?? null
        cachedParent = cachedRow ? scrollParent(cachedRow) : null
      } else if (!cachedParent?.isConnected) {
        cachedParent = scrollParent(cachedRow)
      }
      if (cachedRow && cachedParent) cachedParent.scrollTop += cachedRow.getBoundingClientRect().top - held.top
    }
    follow()
    const moving = [...(scroller.current?.querySelectorAll(".vault-expand") ?? [])]
    if (reducedMotion() || typeof window.ResizeObserver !== "function" || moving.length === 0) { anchor.current = null; return }
    const observer = new window.ResizeObserver(follow)
    for (const element of moving) observer.observe(element)
    // The animation has already moved by the time a frame's callbacks run, so holding the row there also keeps it out of that frame's paint.
    let frame: number | null = null
    const again = () => {
      frame = null
      if (typeof document !== "undefined" && document.visibilityState === "hidden") return
      follow()
      frame = window.requestAnimationFrame(again)
    }
    frame = window.requestAnimationFrame(again)
    const done = window.setTimeout(() => {
      observer.disconnect()
      if (frame !== null) { window.cancelAnimationFrame(frame); frame = null }
      if (anchor.current === held) anchor.current = null
    }, 320)
    return () => {
      observer.disconnect()
      if (frame !== null) { window.cancelAnimationFrame(frame); frame = null }
      window.clearTimeout(done)
    }
  }, [expanded, phone])
  const pick = (id: string, action: VaultEntryAction) => {
    if (phone) { anchor.current = null; choose(id, action); return }
    const row = nameButton(id)
    anchor.current = row ? { id, top: row.getBoundingClientRect().top } : null
    choose(id, action)
  }
  const creatorOf = (entry: VaultEntry) => {
    const creator = kernel.projects?.flatMap(project => project.rooms).flatMap(room => room.agents).find(agent => agent.id === entry.creator)?.name ?? entry.creator ?? "Owner"
    return [creator, entry.provider].filter(Boolean).join(" · ")
  }
  const kindOf = (entry: VaultEntry) => entry.kind === "Generated password" ? "Password" : entry.kind
  const columns = useMemo<readonly DataTableColumn<VaultEntry>[]>(() => [
    { key: "name", label: "Name", width: "21%", sort: { value: entry => entry.name } },
    { key: "kind", label: "Kind", width: "12%", sort: { value: kindOf } },
    { key: "use", label: "Use", width: "18%", sort: { value: entry => vaultUseDisplay(entry).title ?? null } },
    { key: "creator", label: "Created by", width: "14%", sort: { value: creatorOf } },
    { key: "created", label: "Created", width: "19%", numeric: true, sort: { value: entry => entry.createdAt, defaultDirection: "descending" } },
    { key: "lastUsed", label: "Last used", width: "11%", numeric: true },
    { key: "actions", label: "Actions", srOnly: true, width: "calc(var(--density-row) + var(--density-pad-block))" },
  ], [kernel])
  return <DataTable
    columns={columns}
    rows={entries}
    hasActions
    tableProps={{ "data-vault-table": true }}
    beforeRows={!phone && newRow ? <tr className="vault-new-row"><td colSpan={7}>{newRow}</td></tr> : null}
    scroll={{
      ref: scroller,
      tabIndex: 0,
      role: "region",
      ariaLabel: "Secrets",
      afterTable: phone && (newRow || selected) ? <Overlay label={newRow ? "New secret" : selected!.name} className="vault-phone-detail workflow-settings" deferFocus="after-transition" onClose={close}>
        {newRow ?? detail(selected!)}
      </Overlay> : null,
    }}
    renderRow={entry => {
      const open = expanded === entry.id
      const detailRow = !phone && (open || closing === entry.id) ? <DetailRow open={open} onGone={() => setClosing(current => current === entry.id ? null : current)}>{detail(entry)}</DetailRow> : null
      if (entry.unreadable) return <Fragment key={entry.id}>
        <tr aria-selected={open} data-vault-unreadable={entry.id}><th scope="row"><span>{entry.name}</span><span className="vault-phone-meta">{entry.unreadable}</span></th><td className="vault-unreadable" colSpan={5}>{entry.unreadable}</td><td><RowActions entry={entry} choose={action => pick(entry.id, action)} /></td></tr>
        {detailRow}
      </Fragment>
      const use = vaultUseDisplay(entry)
      const phoneMeta = `${kindOf(entry)}${use.title ? ` · ${use.text}` : ""}`
      return <Fragment key={entry.id}>
        <tr aria-selected={open}><th scope="row"><button type="button" className="vault-entry" data-vault-entry={entry.id} aria-expanded={open} onClick={() => pick(entry.id, "details")}><span>{entry.name}</span><span className="vault-phone-meta" title={use.title}>{phoneMeta}</span></button></th><td>{kindOf(entry)}</td><td className="vault-use-cell" title={use.title}>{use.text}</td><td>{creatorOf(entry)}</td><td data-numeric="true">{date(entry.createdAt)}</td><td data-numeric="true">—</td><td><RowActions entry={entry} choose={action => pick(entry.id, action)} /></td></tr>
        {detailRow}
      </Fragment>
    }}
  />
})

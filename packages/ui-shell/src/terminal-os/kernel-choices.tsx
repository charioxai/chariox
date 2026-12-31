// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { MenuChoice } from "../design-system/MenuChoice.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { TextField } from "../design-system/TextField.js"
import { ActionButton } from "../design-system/ActionButton.js"
import { MachineContributionsContext } from "./machine-contributions.js"
import { PhoneSheet } from "./phone-sheet.js"
import { memo, useContext, useEffect, useRef, useState } from "react"
import { ActionControl } from "./action-control.js"
import { reportUiError } from "./ui-error.js"
import { createPortal } from "react-dom"
import { connectivityLabel, formatElapsed, listedKernels, needsUpdate, updateThenRestartHint, type KernelChoice, type KernelId } from "@chariox/terminal-domain"
import { Icon } from "./icon.js"
import { TileBadge } from "./dock.js"
import { Overlay } from "./overlay.js"
import { KernelStatus } from "./kernel-status.js"
import { MachineName, splitMachineName } from "./machine-name.js"
import { KernelRestartButton } from "./kernel-restart-button.js"
import { formatLocaleDateTime } from "./locale-format.js"
import { duplicateNameKernelTag } from "../ui/kernel-removal-copy.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import "./press-styles.js"

/** A row of a kernel chooser: what it says and whether it may be chosen, both settled by the domain (`kernelChoices`, the outline). */
type ListedKernel = KernelChoice

export const KernelRows = memo(function KernelRows({ kernels, selected, choose, forget, note, restart, badge, rename, allowOutdated = false }: { readonly kernels: readonly ListedKernel[]; readonly selected?: string; readonly choose?: (id: string) => void; readonly forget?: (id: KernelId) => Promise<void>; readonly note?: (id: KernelId) => string | null; /** Row 551: restart a kernel (a hot reload of it), where the page can reach kernels. */ readonly restart?: (id: KernelId) => Promise<void>; /** Row 989: waiting Software Update count shown as the shared blue TileBadge on each machine row. */ readonly badge?: (id: KernelId) => number; /** Row 1032: per-row trailing edit pencil to rename any listed machine in place. */ readonly rename?: (id: KernelId, name: string) => Promise<boolean>; /** Row 1470: allow selecting outdated (`needs-update`) machines in the top-bar picker so Software Update can show recovery guidance. */ readonly allowOutdated?: boolean }) {
  const compact = useCompact()
  const confirmationHost = useRef<HTMLDivElement>(null)
  const [unlinking, setUnlinking] = useState<ListedKernel | null>(null)
  const [removing, setRemoving] = useState<readonly string[]>([])
  const [editing, setEditing] = useState<KernelId | null>(null)
  const [busy, setBusy] = useState(false)
  const editingNow = useRef<KernelId | null>(editing)
  editingNow.current = editing
  // UI rule 5: Esc inside the inline rename field cancels only that field; the menu stays open.
  useEffect(() => {
    const doc = confirmationHost.current?.ownerDocument
    if (!doc || !rename) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || !editingNow.current) return
      const target = event.target as Element | null
      if (!target?.closest("[data-machine-rename]")) return
      event.preventDefault()
      event.stopImmediatePropagation()
      setEditing(null)
    }
    doc.addEventListener("keydown", onKeyDown, true)
    return () => doc.removeEventListener("keydown", onKeyDown, true)
  }, [rename])
  const now = Date.now()
  const remove = async (kernel: ListedKernel) => {
    setRemoving(ids => [...ids, kernel.id])
    try { await forget!(kernel.id) }
    catch (error) { reportUiError("kernel.forget", error) }
    finally { setRemoving(ids => ids.filter(id => id !== kernel.id)) }
  }
  const rows = (items: readonly ListedKernel[]) => items.map(kernel => {
    const tag = duplicateNameKernelTag(kernel, items)
    // The machine is the kernel's own name; it is only worth repeating when it says something else.
    const machine = kernel.machineName && kernel.machineName !== kernel.name && kernel.machineName !== splitMachineName(kernel.name).base ? kernel.machineName : null
    // A connected kernel is seen right now; "0m ago" would only repeat the green dot.
    const seen = kernel.connectivity.state === "connected" ? machine ?? "" : kernel.connectivity.state === "needs-update" ? [machine, connectivityLabel(kernel.connectivity)].filter(Boolean).join(" · ") : [machine, `Last seen ${kernel.lastSeenAt === null ? "unknown" : `${formatElapsed(kernel.lastSeenAt, now)} ago`}`].filter(Boolean).join(" · ")
    const extra = note?.(kernel.id)
    const outdated = needsUpdate(kernel)
    // A kernel older than this page cannot take a restart: say what to do, in the relay's own words.
    const detail = [tag, seen, extra, outdated ? updateThenRestartHint : null].filter(Boolean).join(" · ")
    const updateCount = badge?.(kernel.id) ?? 0
    const contents = <><KernelStatus connectivity={kernel.connectivity} name={kernel.name} kernelId={kernel.id} /><span className="kernel-choice-name"><MachineName name={kernel.name} data-owner-view-row />{detail ? <small title={kernel.lastSeenAt === null ? undefined : `${detail} (${formatLocaleDateTime(kernel.lastSeenAt)})`} data-tooltip={kernel.lastSeenAt === null ? detail : undefined} data-tooltip-overflow={kernel.lastSeenAt === null ? "" : undefined}>{detail}</small> : null}</span>{updateCount > 0 ? <TileBadge count={updateCount} inline /> : null}</>
    if (choose) {
      const isEditing = editing === kernel.id
      const canChoose = kernel.availability.listed || (allowOutdated && outdated)
      return <div key={kernel.id} className={`nav-row-action settings-kernel${selected === kernel.id ? " selected" : ""}${rename ? " machine-rename-row" : ""}`} data-settings-kernel={kernel.id} data-kernel-needs-update={outdated ? "true" : undefined} data-machine-rename={isEditing ? kernel.id : undefined}>
        <ActionControl action="kernel.select"><MenuChoice role="menuitemradio" aria-checked={selected === kernel.id} disabled={!canChoose} data-value={kernel.id} tabIndex={isEditing ? -1 : 0} aria-hidden={isEditing ? true : undefined} className={`${selected === kernel.id ? " selected" : ""}`} onClick={() => choose(kernel.id)}>{contents}</MenuChoice></ActionControl>
        {rename ? <ActionControl action="machine.action"><ToolbarButton className="nav-row-trailing-action machine-row-edit" role="menuitem" data-action="edit-machine-name" data-machine-edit={kernel.id} label={`Edit name of ${kernel.name}`} data-tooltip={`Rename ${kernel.name}`} tabIndex={isEditing ? -1 : 0} aria-hidden={isEditing ? true : undefined} onClick={() => setEditing(kernel.id)}><Icon name="edit" /></ToolbarButton></ActionControl> : null}
        {isEditing ? <form className="room-name-form" onSubmit={event => {
          event.preventDefault()
          const next = (event.currentTarget.elements.namedItem("name") as HTMLInputElement).value.trim()
          if (!next || busy) return
          setBusy(true)
          void rename!(kernel.id, next).then(saved => { setBusy(false); if (saved) setEditing(null) })
        }}><TextField compact name="name" defaultValue={kernel.name} aria-label={`Machine name for ${kernel.name}`} maxLength={80} autoFocus disabled={busy} /></form> : null}
        {restart ? <KernelRestartButton kernel={kernel} restart={restart} /> : null}
        {forget ? <ActionControl action="kernel.remove"><ToolbarButton className="nav-row-trailing-action" role="menuitem" label={`Unlink ${kernel.name}`} title={`Unlink ${kernel.name}`} disabled={removing.includes(kernel.id)} onClick={() => setUnlinking(kernel)}><Icon name="trash" /></ToolbarButton></ActionControl> : null}
      </div>
    }
    return <div key={kernel.id} className="status-row settings-kernel settings-kernel-management-row" data-settings-kernel={kernel.id}>
      {contents}
      <span className="status-row-actions">
        {restart ? <KernelRestartButton kernel={kernel} restart={restart} /> : null}
        {forget ? <ActionControl action="kernel.remove"><ActionButton kind="danger" aria-label={`Unlink ${kernel.name}`} disabled={removing.includes(kernel.id)} onClick={() => setUnlinking(kernel)}>Unlink</ActionButton></ActionControl> : null}
      </span>
    </div>
  })
  return <>
    {kernels.length ? <>{!choose ? <div className="settings-window-section">Connected / Reconnecting</div> : null}{rows(kernels)}</> : null}
    <div ref={confirmationHost} />
    {unlinking ? <Overlay label="Confirm unlink" className="app-popup" layer="app-popup-layer" host={confirmationHost.current ?? undefined} deferFocus={compact ? "after-transition" : false} onClose={() => setUnlinking(null)}>
      <div className="app-popup-body">
        <p>Unlink {unlinking.name}? Access from this account will end. You will need to link it again to reconnect.</p>
        <div className="dialog-actions"><ActionControl action="kernel.remove"><ActionButton kind="secondary" data-action="cancel-unlink-kernel" onClick={() => setUnlinking(null)}>Cancel</ActionButton></ActionControl><ActionControl action="kernel.remove"><ActionButton kind="danger" data-solid="true" data-action="confirm-unlink-kernel" onClick={() => { const kernel = unlinking; setUnlinking(null); void remove(kernel) }}>Unlink</ActionButton></ActionControl></div>
      </div>
    </Overlay> : null}
  </>
})

/** A chooser offers the machines that are online or reconnecting; offline ones are only in the Offline table of the Machines window. */
export const KernelChooser = memo(function KernelChooser({ anchor, kernels: inventory, selected, choose, forget, note, badge, create, rename, allowOutdated = false, close }: { /** Per-row trailing edit pencil to rename any listed machine in place. */ readonly rename?: (id: KernelId, name: string) => Promise<boolean>; /** Offers "New managed machine…" under the machines; chosen, it closes the menu and runs this. */ readonly create?: () => void; readonly anchor: HTMLElement; readonly kernels: readonly ListedKernel[]; readonly selected: string; readonly choose: (id: string) => void; readonly forget?: (id: KernelId) => Promise<void>; readonly note?: (id: KernelId) => string | null; /** Row 989: waiting Software Update count shown as the shared blue TileBadge on each machine row. */ readonly badge?: (id: KernelId) => number; /** Row 1470: allow selecting outdated machines in the top-bar picker. */ readonly allowOutdated?: boolean; readonly close: () => void }) {
  const setupDescription = useContext(MachineContributionsContext)?.setupDescription
  const compact = useCompact()
  const panel = useRef<HTMLDivElement>(null)
  const kernels = listedKernels(inventory)
  useChoiceMenu(anchor, panel, close, kernels)
  useFastTouchTap(panel, compact, ".agent-option-choice", ".provider-menu, .agent-option-choices")
  const host = anchor.closest<HTMLElement>(".shell-overlay") ?? anchor.closest<HTMLElement>(".shell") ?? anchor.ownerDocument.body
  return createPortal(<div ref={panel} data-new-room-choices className="provider-menu agent-option-submenu" role="menu" aria-label="Choose machine" tabIndex={-1}><PhoneSheet back={close} opener={anchor} deferFocus={compact} /><div className="agent-option-choices"><KernelRows kernels={kernels} selected={selected} choose={id => { choose(id); anchor.focus() }} forget={forget} note={note} badge={badge} rename={rename} allowOutdated={allowOutdated} />{create ? <><hr /><MenuChoice role="menuitem" data-action="new-managed-machine" onClick={() => { close(); create() }}><Icon name="plus" /><span className="kernel-choice-name"><span>New managed machine…</span><small>{setupDescription}</small></span></MenuChoice></> : null}</div></div>, host)
})

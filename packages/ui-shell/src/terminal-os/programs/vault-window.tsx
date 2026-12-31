// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// the API-backed subset of the whole-window Vault proposal.
import { memo, useEffect, useRef, useState } from "react"
import { useHeadStyle, warmHeadStyle } from "../head-style.js"

import type { OutlineKernel, ProviderAccountsRegistry } from "@chariox/terminal-domain"
import { filterVaultEntries, vaultLeaseLabel } from "@chariox/terminal-domain/vault"

import { useCompact } from "../use-compact.js"
import { useFastTouchTap } from "../use-fast-touch-tap.js"
import { useStore } from "../use-store.js"
import { VaultNewSecret } from "./vault-new-secret.js"
import { useKernelVaultUnlock } from "../use-kernel-vault-unlock.js"
import { VaultSecretTable, type VaultEntryAction } from "./vault-secret-table.js"
import { VaultEntryDetail } from "./vault-entry-detail.js"
import { VaultUnreadableDetail } from "./vault-unreadable-detail.js"
import { vaultStyles } from "./vault-styles.js"
import { inventoryTableStyles } from "../table-styles.js"

const vaultHeadStyles = `${inventoryTableStyles}${vaultStyles}`
warmHeadStyle("vault-window", vaultHeadStyles)
import { PlaceholderView } from "./program-window.js"
import { LoadingMark } from "../loading-mark.js"
import { useQuarterMinuteNow } from "../minute-tick.js"
import { cachedViewMarks } from "../../platform/os-view-cache-window.js"

/** Counts the minutes left of a timed unlock; a change of the lease arrives from the kernel resource feed. */
const VaultLease = memo(function VaultLease({ expiresAt, singleUse, unlockAtStart }: { readonly expiresAt: number | null; readonly singleUse: boolean; readonly unlockAtStart: boolean }) {
  const now = useQuarterMinuteNow(expiresAt !== null)
  return <span className="vault-lease">· {vaultLeaseLabel(expiresAt, now, singleUse, unlockAtStart)}</span>
})

/** The Vault of the selected machine; choosing another machine in the top bar shows that machine's Vault in place. `kernels` are the other machines that can lend a passphrase. */
export const VaultWindow = memo(function VaultWindow({ vaults, kernel, kernels, directoryReady = true, deskActive, requestedUnlock = false }: { readonly requestedUnlock?: boolean; readonly directoryReady?: boolean; readonly vaults: ProviderAccountsRegistry; readonly kernel: OutlineKernel | null; readonly kernels: readonly OutlineKernel[]; readonly deskActive: boolean }) {
  if (!kernel) return directoryReady ? <div className="placeholder-view"><strong>No machines online</strong></div> : <LoadingMark data-vault-window />
  return <VaultKernelView key={kernel.id} vaults={vaults} kernel={kernel} kernels={kernels} deskActive={deskActive} requestedUnlock={requestedUnlock} />
})

const VaultKernelView = memo(function VaultKernelView({ vaults, kernel, kernels, deskActive, requestedUnlock }: { readonly requestedUnlock: boolean; readonly vaults: ProviderAccountsRegistry; readonly kernel: OutlineKernel; readonly kernels: readonly OutlineKernel[]; readonly deskActive: boolean }) {
  useHeadStyle("vault-window", vaultHeadStyles)
  const title = "Vault"
  const phone = useCompact()
  const bodyRef = useRef<HTMLDivElement>(null)
  useFastTouchTap(
    bodyRef,
    Boolean(phone && deskActive),
    "[data-vault-lock], [data-vault-unlock-at-start], [data-vault-new], [data-vault-entry], [data-vault-menu], .vault-unlock-button",
    ".vault-credentials-page",
  )
  const model = vaults.vaultForKernel(kernel.id)
  const entries = vaults.entriesForKernel(kernel.id)
  const inventory = useStore(entries.state)
  const [creating, setCreating] = useState(false)
  const [search, setSearch] = useState("")
  const [selected, select] = useState<{ id: string; action: VaultEntryAction; sequence: number } | null>(null), [notice, setNotice] = useState<string | null>(null)
  const [locking, setLocking] = useState<"waiting" | "sending" | null>(null)
  const [togglingStart, setTogglingStart] = useState<"waiting" | "sending" | null>(null)
  const shown = filterVaultEntries(inventory.entries, search, "")
  // One entry is open at a time, under its own row; a search that hides it closes it.
  const expanded = shown.some(entry => entry.id === selected?.id) ? selected : null
  // A row action (Activity, Replace, Delete) is carried out once, when its row opens; a row that opens again later, after the Vault was locked and unlocked, only shows its details.
  useEffect(() => { if (selected && selected.action !== "details") select({ ...selected, action: "details" }) }, [selected])
  // An entry that is shrinking away keeps the detail it had, so its content does not reset while it leaves.
  const openedAs = useRef(new Map<string, number>())
  if (expanded) openedAs.current.set(expanded.id, expanded.sequence)
  const { locked, offered, expiresAt, singleUse, awaitingPassphrase, lockable, copyUnlockRequests, unlockAtStart = false, options } = useStore(model.state)
  const supportsUnlockAtStart = Boolean(options?.durations.some(duration => duration.kind === "unlock_at_kernel_start"))
  // Windows of one kernel share the model and every Desk stays mounted: only the window that asked draws the popup.
  // Status and entries come from the kernel resource feed: remembered at once, then every change the kernel pushes (a lease that ends included).
  const { ask, popup } = useKernelVaultUnlock(vaults, kernel, "vault_window", undefined, kernels, !phone || deskActive)
  // The popup opens once, as the window opens on the Desk in view. A Vault that locks later, on any Desk, only shows its locked
  // text: every Desk stays mounted and the popup is global, so it must not take the focus from what the person is doing.
  const opening = useRef(true)
  useEffect(() => {
    if (!opening.current || !deskActive || locked === null) return
    opening.current = false
    if (locked && (requestedUnlock || !offered)) ask()
  }, [model, locked, offered, deskActive, requestedUnlock])
  // Lock waits for the link when it is not up and is sent once then; "Sending…" only shows after two seconds, and a kernel out of reach fails with its reason.
  const lock = async () => {
    setNotice(null); setLocking("waiting")
    const outcome = await model.lock({ onSlow: () => setLocking("sending") })
    setLocking(null)
    if (!outcome.ok) setNotice(outcome.message)
  }
  const toggleUnlockAtStart = async () => {
    setNotice(null); setTogglingStart("waiting")
    const outcome = await model.setUnlockAtStart(!unlockAtStart, { onSlow: () => setTogglingStart("sending") })
    setTogglingStart(null)
    if (!outcome.ok) setNotice(outcome.message)
  }
  // Its file is only set aside and its value stays, so Delete asks nothing.
  const removeUnreadable = async (id: string) => {
    setNotice(null); select(null)
    const outcome = await entries.delete(id)
    if (!outcome.ok) setNotice(outcome.message)
  }
  useEffect(() => { if (phone && locked) { setCreating(false); select(null) } }, [phone, locked])
  const open = locked === false
  const showUnlockAtStart = open && lockable !== false && supportsUnlockAtStart
  return <div ref={bodyRef} className="vault-window-body" {...cachedViewMarks("vault", locked !== null && !(open && !inventory.received))}>
    <div className="vault-window-toolbar" data-has-unlock-at-start={showUnlockAtStart ? "true" : undefined} role="toolbar" aria-label="Vault">{open ? <span className="vault-state" data-vault-status><strong>Unlocked</strong><VaultLease expiresAt={expiresAt} singleUse={singleUse} unlockAtStart={unlockAtStart} /></span> : null}<span className="vault-toolbar-spacer" />{showUnlockAtStart ? <button type="button" className="button-secondary" data-vault-unlock-at-start={unlockAtStart ? "on" : "off"} disabled={Boolean(inventory.busy) || locking !== null || togglingStart !== null} onClick={() => void toggleUnlockAtStart()}>{togglingStart === "sending" ? "Sending…" : unlockAtStart ? "Disable auto-unlock" : "Unlock at start"}</button> : null}{open && lockable !== false ? <button type="button" className="button-secondary" data-vault-lock disabled={Boolean(inventory.busy) || locking !== null || togglingStart !== null} onClick={() => void lock()}>{locking === "sending" ? "Sending…" : "Lock"}</button> : null}</div>
    {copyUnlockRequests.map(request => <div key={request.interactionId} className="vault-window-toolbar" data-vault-copy-unlock>
      <strong>Vault unlock requested</strong>
      <button type="button" className="button-inverted" onClick={ask}>{awaitingPassphrase ? "Create Vault" : "Unlock"}</button>
      <button type="button" className="button-secondary" onClick={() => { void model.cancelCopyUnlock(request.interactionId).then(result => { if (!result.ok) setNotice(result.message) }) }}>Cancel</button>
    </div>)}
    {locked === null || (locked === false && !inventory.received) ? <LoadingMark data-vault-window />
      : locked && awaitingPassphrase ? <PlaceholderView icon="vault" title={title} line="No Vault yet" className="vault-placeholder" data-vault-window onClick={ask}><button type="button" className="button-inverted vault-unlock-button" onClick={ask}>Create Vault</button></PlaceholderView>
      : locked ? <PlaceholderView icon="vault" title={title} line="Locked" className="vault-placeholder" data-vault-window onClick={ask}><p className="vault-locked-line">Unlocking lets your agents use your saved secrets for as long as you choose.</p><button type="button" className="button-inverted vault-unlock-button" onClick={ask}>Unlock</button></PlaceholderView>
      : <div className="vault-design" data-vault-window aria-label={title}>
      <section className="vault-credentials-page workflow-settings" data-vault-credentials aria-label="Secrets">
        <div className="vault-filters"><input type="search" className="ui-input" aria-label="Search secrets" placeholder="Search secrets" value={search} onChange={event => setSearch(event.target.value)} /><button type="button" className="button-inverted" data-vault-new disabled={creating} onClick={() => setCreating(true)}>New secret</button></div>
        <VaultSecretTable close={() => { if (creating) setCreating(false); else select(null) }} newRow={creating ? <VaultNewSecret busy={Boolean(inventory.busy)} cancel={() => setCreating(false)} save={async secret => {
          const outcome = await entries.create(secret)
          if (outcome.ok) {
            setCreating(false); setSearch("")
            if (outcome.id) select(previous => ({ id: outcome.id!, action: "details", sequence: (previous?.sequence ?? 0) + 1 }))
          }
          return outcome
        }} /> : null} entries={shown} kernel={kernel} expanded={expanded?.id ?? null} choose={(id, action) => action === "delete" && shown.some(entry => entry.id === id && entry.unreadable) ? void removeUnreadable(id) : select(previous => action === "details" && previous?.id === id ? null : { id, action, sequence: (previous?.sequence ?? 0) + 1 })} detail={entry => entry.unreadable ? <VaultUnreadableDetail key={`${entry.id}:${openedAs.current.get(entry.id) ?? 0}`} entry={entry} model={entries} initialAction={expanded?.id === entry.id ? expanded.action : "details"} busy={Boolean(inventory.busy)} connected={deskActive} remove={() => void removeUnreadable(entry.id)} close={() => select(null)} /> : <VaultEntryDetail key={`${entry.id}:${openedAs.current.get(entry.id) ?? 0}`} entry={entry} model={entries} kernel={kernel} initialAction={expanded?.id === entry.id ? expanded.action : "details"} busy={Boolean(inventory.busy)} connected={deskActive} onLocked={ask} />} />
        {!shown.length && inventory.received ? <p className="vault-empty">{search ? "No matching secrets." : "No secrets yet."}</p> : null}
      </section>
    </div>}
    {notice ? <p className="vault-action-notice" role="alert">{notice}</p> : null}
    {popup}
  </div>
})

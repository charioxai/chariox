// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Generic plain-folder sync badge and panel for Files (desktop popover + phone sheet).
// Targets peers strictly by machine name, never raw kernel IDs.
import { MenuChoice } from "../../../design-system/MenuChoice.js"
import { ActionButton } from "../../../design-system/ActionButton.js"
import { OpenArea } from "../../../design-system/OpenArea.js"
import { memo, useState, type FormEvent } from "react"
import { plainKernelFailure, type CreateFolderSyncInput, type FolderSync, type FolderSyncPeer, type FolderSyncState } from "@chariox/terminal-domain"

import { nameOf } from "./files-paths.js"

const stateLabels: Record<FolderSyncState, string> = {
  synced: "Synced",
  syncing: "Syncing",
  offline: "Offline",
  conflict: "Conflict",
  paused: "Paused",
}

function normalizePath(path: string): string {
  return path.length > 1 ? path.replace(/\/+$/, "") : path
}

/** Finds the synced folder that owns `folder` (exact match or ancestor). */
export function activeFolderSync(syncs: readonly FolderSync[], folder: string | null): FolderSync | null {
  if (!folder) return null
  const target = normalizePath(folder)
  let best: FolderSync | null = null
  for (const sync of syncs) {
    const root = normalizePath(sync.path)
    if (target === root || target.startsWith(`${root}/`)) {
      if (!best || root.length > normalizePath(best.path).length) best = sync
    }
  }
  return best
}

export function peerStoppedSync(peer: FolderSyncPeer): boolean {
  return peer.state === "paused" && Boolean(peer.error?.trim())
}

export function stoppedSyncPeers(sync: FolderSync): readonly FolderSyncPeer[] {
  return sync.peers.filter(peerStoppedSync)
}

export function syncToneClass(state: FolderSyncState): string {
  if (state === "synced") return "files-sync-tone-ok"
  if (state === "conflict" || state === "offline") return "files-sync-tone-warn"
  return "files-sync-tone-muted"
}

export function syncPillToneClass(sync: FolderSync): string {
  if (stoppedSyncPeers(sync).length > 0) return "files-sync-tone-warn"
  return syncToneClass(sync.state)
}

/** Compact label shown on the toolbar pill when viewing a synced folder. */
export function syncPillLabel(sync: FolderSync): string {
  if (sync.state === "conflict") {
    const count = sync.conflicts.length
    return count > 0 ? `Conflict · ${count}` : "Conflict"
  }
  if (sync.state === "syncing") {
    return sync.pendingFiles > 0 ? `Syncing · ${sync.pendingFiles}` : "Syncing"
  }
  const stopped = stoppedSyncPeers(sync)
  if (stopped.length > 0) {
    return stopped.length === 1 ? `${stopped[0]!.machine} stopped` : "Sync stopped"
  }
  if (sync.state === "offline") return "Offline"
  if (sync.state === "paused") return "Paused"
  return `Synced · ${sync.machineCount} machines`
}

export function syncPillTooltip(sync: FolderSync): string {
  const stopped = stoppedSyncPeers(sync)
  if (stopped.length === 1 && stopped[0]!.error) return stopped[0]!.error
  if (stopped.length > 1) return `${stopped.map(peer => peer.machine).join(", ")} stopped syncing this folder.`
  return syncPillLabel(sync)
}

function joinSyncConflictPath(root: string, rel: string): string {
  const cleanRoot = normalizePath(root)
  const cleanRel = rel.replace(/^\/+/, "")
  return `${cleanRoot}/${cleanRel}`
}

const conflictMarker = " (conflict, "

/** Derives the original filename for a kernel-generated conflict copy `name (conflict, <machine>, <time>).ext`. */
export function conflictOriginalName(fileName: string): string | null {
  const start = fileName.lastIndexOf(conflictMarker)
  if (start <= 0) return null
  const close = fileName.indexOf(")", start + conflictMarker.length)
  if (close < 0) return null
  const ext = fileName.slice(close + 1)
  if (ext.length > 0 && (!ext.startsWith(".") || ext.includes("/"))) return null
  return `${fileName.slice(0, start)}${ext}`
}

export interface FilesSyncPanelProps {
  readonly folder: string | null
  readonly activeSync: FolderSync | null
  readonly syncs: readonly FolderSync[]
  readonly peerMachines: readonly string[]
  readonly createSync: (input: CreateFolderSyncInput) => Promise<void>
  readonly setPaused: (syncId: string, paused: boolean) => Promise<void>
  readonly removeSync: (syncId: string) => Promise<void>
  readonly openFolder: (path: string) => void
  readonly revealFile: (path: string) => void
  readonly keepConflict: (conflictPath: string, originalName: string) => Promise<void>
  readonly trashConflict: (conflictPath: string) => Promise<void>
  readonly close?: () => void
}

export const FilesSyncPanel = memo(function FilesSyncPanel({
  folder,
  activeSync,
  syncs,
  peerMachines,
  createSync,
  setPaused,
  removeSync,
  openFolder,
  revealFile,
  keepConflict,
  trashConflict,
  close,
}: FilesSyncPanelProps) {
  const defaultMachine = peerMachines[0] ?? ""
  const defaultRemotePath = folder ? `~/${nameOf(folder)}` : "~/Synced"
  const [machine, setMachine] = useState(defaultMachine)
  const [remotePath, setRemotePath] = useState(defaultRemotePath)
  const [confirmStopId, setConfirmStopId] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const selectedMachine = peerMachines.includes(machine) ? machine : defaultMachine
  const otherSyncs = syncs.filter(sync => sync.syncId !== activeSync?.syncId)
  const confirmingStop = activeSync !== null && confirmStopId === activeSync.syncId
  const stoppedPeers = activeSync ? stoppedSyncPeers(activeSync) : []
  const allPeersStopped = activeSync !== null && activeSync.peers.length > 0 && stoppedPeers.length === activeSync.peers.length

  const run = async (task: () => Promise<void>) => {
    setBusy(true)
    setError(null)
    try { await task() } catch (err) { setError(plainKernelFailure(err instanceof Error ? err.message : String(err))) } finally { setBusy(false) }
  }

  const submitCreate = (event: FormEvent) => {
    event.preventDefault()
    if (!folder || !selectedMachine || !remotePath.trim()) return
    void run(() => createSync({
      name: nameOf(folder),
      path: folder,
      machines: [{ machine: selectedMachine, path: remotePath.trim() }],
    }))
  }

  return <div className="files-sync-panel" data-files-sync-panel>
    {activeSync ? <div className="files-sync-section" data-files-sync-active={activeSync.syncId} data-files-sync-state={activeSync.state}>
      <div className="files-sync-peers">
        {activeSync.peers.map(peer => {
          const stopped = peerStoppedSync(peer)
          return <div key={`${peer.machine}:${peer.path}`} className="files-sync-peer" data-files-sync-peer={peer.machine}>
            <span className="files-name" title={`${peer.machine} — ${peer.path}`}>{peer.machine}</span>
            <span className="files-sync-peer-path" title={peer.path}>{peer.path}</span>
            <span className={`files-sync-peer-state ${stopped ? "files-sync-tone-warn" : syncToneClass(peer.state)}`}>{stopped ? "Stopped" : stateLabels[peer.state]}</span>
            {peer.state === "paused" && peer.error ? <span className="files-sync-peer-reason">{peer.error}</span> : null}
          </div>
        })}
      </div>
      {activeSync.conflicts.length > 0 ? <div className="files-sync-conflicts" data-files-sync-conflicts>
        {activeSync.conflicts.map(rel => {
          const fullPath = joinSyncConflictPath(activeSync.path, rel)
          const originalName = conflictOriginalName(nameOf(fullPath))
          return <div key={rel} className="agent-option-choice files-sync-conflict-row" data-files-sync-conflict-row={rel}>
            <OpenArea className="files-sync-conflict-name" data-files-sync-conflict={rel} title={rel} disabled={busy} onClick={() => revealFile(fullPath)}>
              <span className="files-name">{rel}</span>
            </OpenArea>
            <div className="files-sync-conflict-actions">
              <ActionButton kind="secondary" compact data-files-sync-conflict-open={rel} disabled={busy} onClick={() => revealFile(fullPath)}>Open</ActionButton>
              {originalName ? <ActionButton kind="secondary" compact data-files-sync-conflict-keep={rel} disabled={busy} onClick={() => void run(() => keepConflict(fullPath, originalName))}>Keep this one</ActionButton> : null}
              <ActionButton kind="secondary" compact data-files-sync-conflict-trash={rel} disabled={busy} onClick={() => void run(() => trashConflict(fullPath))}>Move to Trash</ActionButton>
            </div>
          </div>
        })}
      </div> : null}
      {allPeersStopped ? <>
        <p className="files-sync-peer-reason">Files stay on disk. Sync again to reconnect, or end sync here.</p>
        <div className="files-sync-actions">
          <ActionButton kind="inverted" compact data-files-sync-pause disabled={busy} onClick={() => void run(() => setPaused(activeSync.syncId, false))}>
            Sync again
          </ActionButton>
          <ActionButton kind="secondary" compact data-files-sync-remove disabled={busy} onClick={() => void run(() => removeSync(activeSync.syncId))}>
            End sync
          </ActionButton>
        </div>
      </> : confirmingStop ? <div className="files-sync-confirm" data-files-sync-stop-confirm>
        <span className="files-sync-note">Stop syncing? Files stay on disk.</span>
        <div className="files-sync-actions">
          <ActionButton kind="secondary" compact data-files-sync-remove-confirm disabled={busy} onClick={() => void run(async () => { await removeSync(activeSync.syncId); setConfirmStopId(null) })}>
            Stop syncing
          </ActionButton>
          <ActionButton kind="ghost" compact data-files-sync-remove-cancel disabled={busy} onClick={() => setConfirmStopId(null)}>
            Cancel
          </ActionButton>
        </div>
      </div> : <div className="files-sync-actions">
        {stoppedPeers.length > 0 && !activeSync.paused ? <ActionButton kind="inverted" compact data-files-sync-reenroll disabled={busy} onClick={() => void run(() => setPaused(activeSync.syncId, false))}>
          Sync again
        </ActionButton> : null}
        <ActionButton kind="secondary" compact data-files-sync-pause disabled={busy} onClick={() => void run(() => setPaused(activeSync.syncId, !activeSync.paused))}>
          {activeSync.paused ? "Resume" : "Pause"}
        </ActionButton>
        <ActionButton kind="secondary" compact data-files-sync-remove disabled={busy} onClick={() => setConfirmStopId(activeSync.syncId)}>
          Stop syncing
        </ActionButton>
      </div>}
    </div> : folder ? <form className="files-sync-section files-sync-form" data-files-sync-form onSubmit={submitCreate}>
      {peerMachines.length > 0 ? <>
        <label className="files-sync-field">
          <span>With machine</span>
          <select value={selectedMachine} onChange={event => setMachine(event.target.value)} data-files-sync-machine disabled={busy}>
            {peerMachines.map(name => <option key={name} value={name}>{name}</option>)}
          </select>
        </label>
        <label className="files-sync-field">
          <span>Folder on {selectedMachine}</span>
          <input type="text" value={remotePath} onChange={event => setRemotePath(event.target.value)} placeholder="~/Notes" data-files-sync-remote-path disabled={busy} />
        </label>
        <div className="files-sync-actions">
          <ActionButton kind="inverted" compact type="submit" data-files-sync-create disabled={busy || !remotePath.trim()}>Sync folder</ActionButton>
          {close ? <ActionButton kind="ghost" compact data-files-sync-create-cancel disabled={busy} onClick={close}>Cancel</ActionButton> : null}
        </div>
      </> : <>
        <p className="files-sync-note">Pair another machine to sync this folder.</p>
        {close ? <div className="files-sync-actions">
          <ActionButton kind="ghost" compact data-files-sync-close onClick={close}>Close</ActionButton>
        </div> : null}
      </>}
    </form> : null}

    {otherSyncs.length > 0 ? <div className="files-sync-section files-sync-list" data-files-sync-list>
      <span className="files-sync-note">Synced folders</span>
      {otherSyncs.map(sync => <MenuChoice key={sync.syncId} className="files-sync-list-item" data-files-sync-item={sync.syncId} onClick={() => openFolder(sync.path)}>
        <span className="files-name" title={sync.path}>{sync.name}</span>
        <span className={`files-sync-badge ${syncPillToneClass(sync)}`}>
          <span className="files-sync-dot" aria-hidden="true" />
          <span>{syncPillLabel(sync)}</span>
        </span>
      </MenuChoice>)}
    </div> : null}

    {error ? <p className="files-refusal" role="alert">{error}</p> : null}
  </div>
})

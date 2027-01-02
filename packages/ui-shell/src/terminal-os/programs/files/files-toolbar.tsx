// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../../../design-system/ActionButton.js"
import { memo, type ReactNode } from "react"
import type { FolderSync } from "@chariox/terminal-domain"

import { ActionControl } from "../../action-control.js"
import { Icon } from "../../icon.js"

import type { FilesView, FinderMode } from "./files-state.js"
import { syncPillLabel, syncPillToneClass, syncPillTooltip } from "./files-sync.js"

function SwitchImpl<T extends string>({ label, value, options, choose, attribute }: { readonly label: string; readonly value: T; readonly options: readonly { readonly id: T; readonly label: string }[]; readonly choose: (id: T) => void; readonly attribute: string }) {
  return <div className="files-switch" role="tablist" aria-label={label}>
    {options.map(option => <ActionControl key={option.id} action="files.view"><button type="button" role="tab" className={`window-tab${value === option.id ? " active" : ""}`} aria-selected={value === option.id} {...{ [attribute]: option.id }} onClick={() => choose(option.id)}>{option.label}</button></ActionControl>)}
  </div>
}
const Switch = memo(SwitchImpl) as typeof SwitchImpl

export interface ToolbarProps {
  readonly phoneMenu?: ReactNode
  readonly picker: ReactNode
  readonly view: FilesView
  readonly mode: FinderMode
  readonly setView: (view: FilesView) => void
  readonly setMode: (mode: FinderMode) => void
  readonly canCopy: boolean
  readonly canPaste: boolean
  readonly canDownload: boolean
  readonly copy: () => void
  readonly cut: () => void
  readonly paste: () => void
  readonly download: () => void
  readonly upload: () => void
  readonly hasTransfers: boolean
  /** Set while a transfer runs: the Transfers button turns and says how far the bytes are. */
  readonly progress: { readonly percent: number | null } | null
  readonly transfersOpen: boolean
  readonly toggleTransfers: (button: HTMLElement) => void
  readonly activeSync?: FolderSync | null
  readonly showSyncControl?: boolean
  readonly syncOpen?: boolean
  readonly toggleSync?: (button: HTMLElement) => void
  readonly pasteRef: (button: HTMLButtonElement | null) => void
  readonly transfersRef?: (button: HTMLButtonElement | null) => void
}

export const FilesToolbar = memo(function FilesToolbar(props: ToolbarProps) {
  return <div className="files-toolbar workflow-settings" role="toolbar" aria-label="Files">
    {props.phoneMenu ?? props.picker}
    {!props.phoneMenu && <FilesLayouts {...props} />}
    <span className="files-toolbar-spacer" />
    <ActionControl action="files.entry"><ActionButton kind="secondary" className="files-toolbar-action" data-labeled={props.phoneMenu ? "true" : undefined} data-files-copy disabled={!props.canCopy} onClick={props.copy} aria-label="Copy" data-tooltip="Copy"><Icon name="copy" />{props.phoneMenu && <small>Copy</small>}</ActionButton></ActionControl>
    <ActionControl action="files.entry"><ActionButton kind="secondary" className="files-toolbar-action" data-labeled={props.phoneMenu ? "true" : undefined} data-files-cut disabled={!props.canCopy} onClick={props.cut} aria-label="Cut" data-tooltip="Cut"><Icon name="cut" />{props.phoneMenu && <small>Cut</small>}</ActionButton></ActionControl>
    <ActionControl action="files.entry"><ActionButton ref={props.pasteRef} kind="secondary" className="files-toolbar-action" data-labeled={props.phoneMenu ? "true" : undefined} data-files-paste disabled={!props.canPaste} onClick={props.paste} aria-label="Paste" data-tooltip="Paste"><Icon name="paste" />{props.phoneMenu && <small>Paste</small>}</ActionButton></ActionControl>
    <ActionControl action="files.entry"><ActionButton kind="secondary" className="files-toolbar-action" data-labeled={props.phoneMenu ? "true" : undefined} data-files-download disabled={!props.canDownload} onClick={props.download} aria-label="Download" data-tooltip="Download"><Icon name="download" />{props.phoneMenu && <small>Download</small>}</ActionButton></ActionControl>
    <ActionControl action="files.entry"><ActionButton kind="secondary" className="files-toolbar-action" data-labeled={props.phoneMenu ? "true" : undefined} data-files-upload onClick={props.upload} aria-label="Upload" data-tooltip="Upload"><Icon name="upload" />{props.phoneMenu && <small>Upload</small>}</ActionButton></ActionControl>
    {props.showSyncControl && props.toggleSync ? <button type="button" className={`button-secondary files-sync-pill${props.activeSync ? ` ${syncPillToneClass(props.activeSync)}` : ""}`} data-files-sync-toggle data-files-sync-state={props.activeSync?.state} aria-haspopup="dialog" aria-expanded={Boolean(props.syncOpen)} onClick={event => props.toggleSync!(event.currentTarget)} aria-label={props.activeSync ? syncPillTooltip(props.activeSync) : "Sync folder"} data-tooltip={props.activeSync ? syncPillTooltip(props.activeSync) : "Sync folder"}>
      {props.activeSync ? <>
        {props.activeSync.state === "syncing" ? <span className="files-transfer-spinner" aria-hidden="true" /> : <span className="files-sync-dot" aria-hidden="true" />}
        <span className="files-sync-pill-label">{syncPillLabel(props.activeSync)}</span>
      </> : <><Icon name="transfers" /><span className="files-sync-pill-label">Sync</span></>}
    </button> : null}
    <span className="files-toolbar-transfers-slot" data-has-transfers={props.hasTransfers ? "true" : "false"}>
      {props.hasTransfers ? <ActionControl action="files.transfers"><ActionButton ref={props.transfersRef} kind="secondary" className="files-toolbar-action" data-files-transfers-toggle aria-haspopup="dialog" aria-expanded={props.transfersOpen} onClick={event => props.toggleTransfers(event.currentTarget)} aria-label="Transfers" data-tooltip="Transfers" data-files-transfers-running={props.progress ? "" : undefined}>
        {props.progress ? <><span className="files-transfer-spinner" aria-hidden="true" />{props.progress.percent !== null ? <span className="files-transfers-percent" data-files-transfers-percent>{props.progress.percent}%</span> : null}</> : <Icon name="transfers" />}
      </ActionButton></ActionControl> : null}
    </span>
  </div>
})

const layouts = [{ id: "columns", label: "Columns" }, { id: "list", label: "List" }, { id: "icons", label: "Icons" }] as const

/** `phone`: the phone has no columns; a folder set to columns is drawn there as a list. */
export const FilesLayouts = memo(function FilesLayouts({ phone = false, ...props }: Pick<ToolbarProps, "view" | "mode" | "setView" | "setMode"> & { readonly phone?: boolean }) {
  return <>
    <Switch label="View" value={props.view} attribute="data-files-view-toggle" choose={props.setView} options={[{ id: "finder", label: "Finder" }, { id: "editor", label: "Editor" }]} />
    {props.view === "finder" ? <Switch label="Layout" value={phone && props.mode === "columns" ? "list" : props.mode} attribute="data-files-mode" choose={props.setMode} options={phone ? layouts.filter(({ id }) => id !== "columns") : layouts} /> : null}
  </>
})

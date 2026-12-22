// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Files view of a Room: that Room's machine only, the whole machine, starting in the Room's workspace when it has one.
import { memo, useCallback, type Dispatch } from "react"
import type { FilesRegistryApi, KernelId, Store } from "@chariox/terminal-domain"

import type { FilesBrowserProps } from "./files-browser.js"
import { FilesBrowserView } from "./files-browser-view.js"
import type { DetectFormat } from "./files-format.js"
import type { DeviceTransfer } from "./files-device-transfers.js"
import type { FilesAction, FilesState } from "./files-state.js"

export type FilesRoomViewProps = {
  readonly files: FilesRegistryApi
  readonly kernel: { readonly id: KernelId; readonly name: string }
  /** What the person did in the view. The Room window keeps it, because another view of the tile takes this one off the screen and it must find all as it was. */
  readonly state: FilesState
  readonly dispatch: Dispatch<FilesAction>
  /** The uploads and downloads this tile started; the Room window keeps them for the same reason. */
  readonly device: Store<readonly DeviceTransfer[]>
  /** The folder the view starts in: the Room's workspace worktree, else null for the home folder. */
  readonly start: string | null
  /** A file the person asked for from the transcript: an absolute path, the line to show in it when the reference named one, and a counter that tells one request from the next. */
  readonly request: FilesBrowserProps["request"]
  readonly detect?: DetectFormat
  readonly split?: FilesBrowserProps["split"]
}

export const FilesRoomView = memo(function FilesRoomView({ files, kernel, state, dispatch, device, start, request, detect, split }: FilesRoomViewProps) {
  const names = useCallback(() => kernel.name, [kernel.name])
  return <FilesBrowserView registry={files} kernel={kernel} picker={null} names={names} state={state} dispatch={dispatch} device={device} start={start} request={request} split={split} {...(detect ? { detect } : {})} />
})

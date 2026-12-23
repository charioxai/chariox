// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { folderLoading, type FolderRead } from "./use-folders.js"

/** A folder that was read and holds nothing says so; before, it looked like one that never loaded. */
export const FolderEmpty = ({ read }: { readonly read: FolderRead }) =>
  read.listing?.entries.length === 0 && !folderLoading(read) ? <p className="files-empty">No files yet.</p> : null

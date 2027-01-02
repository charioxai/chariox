// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../design-system/ActionButton.js"
import { ActionControl } from "./action-control.js"
/**
 * What a view whose code failed to load shows in its place. Chrome keeps a failed module import for the life of the page, and a
 * deploy can replace the chunk, so asking again on this page fails the same way: a reload is what loads it.
 */
import { memo } from "react"

export const ChunkLoadFailed = memo(function ChunkLoadFailed({ message, autoFocus = false }: { readonly message: string; readonly autoFocus?: boolean }) {
  return (
    <div className="placeholder-view chunk-load-failed" data-chunk-load-failed-view="true">
      <p role="alert" data-chunk-load-failed>{message}</p>
      <ActionControl action="shell.reload"><ActionButton kind="inverted" data-action="reload-after-failed-chunk" autoFocus={autoFocus} onClick={event => event.currentTarget.ownerDocument.defaultView?.location.reload()}>Reload Chariox</ActionButton></ActionControl>
    </div>
  )
})

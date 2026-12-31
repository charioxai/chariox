// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type ComponentProps } from "react"
import { ChunkLoadFailed } from "./chunk-load-failed.js"
import { deferredChunk, useDeferredChunk } from "./deferred-chunk.js"
import type { NewRoom } from "./new-room.js"
import { DeferredOverlay as Overlay } from "./deferred-overlay.js"
import { withPressStyles } from "./press-ready.js"

const dialog = deferredChunk("new-room", withPressStyles(() => import("./new-room.js")))
export const loadNewRoomDialog = dialog.load

/** Starts loading the New Room chunk ahead of a click so the popup opens without a blank pause. */
export function preloadNewRoomDialog(): void {
  void dialog.load().catch(() => {})
}

export const NewRoomDialog = memo(function NewRoomDialog(props: ComponentProps<typeof NewRoom>) {
  const state = useDeferredChunk(dialog)
  if (state === "loading") return null
  if (state === "failed") {
    return <Overlay label="New Room" className="app-popup new-room-popup" layer="app-popup-layer" onClose={props.close}>
      <div className="app-popup-body">
        <ChunkLoadFailed message="New Room did not load." autoFocus />
      </div>
    </Overlay>
  }
  return <state.NewRoom {...props} />
})

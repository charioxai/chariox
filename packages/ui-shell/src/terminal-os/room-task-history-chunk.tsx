// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type ComponentProps } from "react"
import { ChunkLoadFailed } from "./chunk-load-failed.js"
import { deferredChunk, useDeferredChunk } from "./deferred-chunk.js"
import { LoadingMark } from "./loading-mark.js"
import type { RoomTaskHistory } from "./room-task-history.js"
import { withPressStyles } from "./press-ready.js"

const history = deferredChunk("room.history.load", withPressStyles(() => import("./room-task-history.js")))

export const RoomTaskHistoryChunk = memo(function RoomTaskHistoryChunk(props: ComponentProps<typeof RoomTaskHistory>) {
  const state = useDeferredChunk(history)
  if (state === "loading") return <LoadingMark />
  if (state === "failed") return <div className="room-view-list"><ChunkLoadFailed message="Room history did not load." /></div>
  return <state.RoomTaskHistory {...props} />
})

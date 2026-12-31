// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type ComponentProps } from "react"
import { ChunkLoadFailed } from "./chunk-load-failed.js"
import { deferredChunk, useDeferredChunk } from "./deferred-chunk.js"
import { LoadingMark } from "./loading-mark.js"
import type { RoomCollaborators } from "./room-collaborators.js"
import { withPressStyles } from "./press-ready.js"

const collaborators = deferredChunk("room.collaborators.load", withPressStyles(() => import("./room-collaborators.js")))

export const RoomCollaboratorsChunk = memo(function RoomCollaboratorsChunk(props: ComponentProps<typeof RoomCollaborators>) {
  const state = useDeferredChunk(collaborators)
  if (state === "loading") return <LoadingMark />
  if (state === "failed") return <div className="room-view-list"><ChunkLoadFailed message="Collaborators did not load." /></div>
  return <state.RoomCollaborators {...props} />
})

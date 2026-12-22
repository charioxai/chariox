// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The tab's UI surface (its hub, the shell's UI host and its state) is not in the first paint: the shell asks for its chunk as it mounts,
// so the kernel sees the tab a chunk later, and no agent can call it before then. A failed load stays silent (reported) and is asked
// again when the shell mounts again.
import { memo } from "react"
import type { UiSurfaceProps } from "./ui-surface.js"
import { deferredChunk, useDeferredChunk } from "../deferred-chunk.js"

const uiSurface = deferredChunk("ui-surface.load", () => import("./ui-surface.js"))

export const UiSurface = memo(function UiSurface(props: UiSurfaceProps) {
  const loaded = useDeferredChunk(uiSurface)
  return typeof loaded === "string" ? null : <loaded.UiSurface {...props} />
})

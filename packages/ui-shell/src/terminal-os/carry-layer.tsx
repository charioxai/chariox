// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The prototype's carried token/pane portal: nothing while no agent is carried; the pane is its own chunk (carry-pane.tsx).
import { memo } from "react"
import { useCarryAgent } from "./carry-state.js"
import { ChunkLoadFailed } from "./chunk-load-failed.js"
import { deferredChunk, useDeferredChunk, type DeferredChunk } from "./deferred-chunk.js"
import { DeferredOverlay as Overlay } from "./deferred-overlay.js"
import type { CarriedAgent } from "./carry-state.js"
import type { Controls } from "./carry-pane.js"

type CarryPane = typeof import("./carry-pane.js")
const carriedPane = deferredChunk<CarryPane>("carry-pane.load", () => import("./carry-pane.js"))
/** Fetched once the first paint is done (lazy-surfaces.tsx), so a carry never waits on it. */
export const loadCarriedPane = carriedPane.load

export const CarryLayer = memo(function CarryLayer({ shortcut }: { readonly shortcut: string }) {
  const carry = useCarryAgent()
  return carry?.carried ? <CarriedPaneChunk chunk={carriedPane} carry={carry} carried={carry.carried} shortcut={shortcut} /> : null
})

/** The carried pane once its chunk is in. A chunk that did not load says so with a reload; closing that puts the agent back in its pane,
 *  so a carry never leaves the person with neither the token nor the pane. */
export const CarriedPaneChunk = memo(function CarriedPaneChunk({ chunk, ...props }: { readonly chunk: DeferredChunk<CarryPane>; readonly carry: Controls; readonly carried: CarriedAgent; readonly shortcut: string }) {
  const pane = useDeferredChunk(chunk)
  if (pane === "failed") return <Overlay label="Carried agent" className="overview-sheet" onClose={() => props.carry.returnToPane()}><ChunkLoadFailed message="The carried agent did not load." autoFocus /></Overlay>
  return typeof pane === "object" ? <pane.CarriedPane {...props} /> : null
})

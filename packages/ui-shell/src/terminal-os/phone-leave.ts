// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { phoneMediaQuery } from "@chariox/terminal-os-model"
import { batteryMode } from "./battery-mode.js"

/** A surface that is gone is taken away by its movement's end, and at the latest after this long (ms). */
const latest = 600
const leaving = new WeakMap<HTMLElement, () => void>()

/** Not in the saving mode, and not where the person wants no movement. */
const moves = (doc: Document) => batteryMode(doc) !== "saving" && !doc.defaultView?.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches

interface Leave {
  /** Keeps its place. */
  readonly scroller?: HTMLElement
  /** The surface was in the browser's top layer and goes back there. */
  readonly topLayer?: boolean
  /** Where it leaves from when its own parent goes too. */
  readonly host?: HTMLElement
  /** Gives the surface the look it had while it was open. Returns what takes that look off again. */
  readonly dress?: () => () => void
}

/**
 * A closed phone surface moves out instead of vanishing (row 1394). Call it from the layout cleanup of the surface: React then lets go of `layer`
 * or hides it, and the same element is shown for the length of its movement, without input, focus or name, so the next touch reaches what is below
 * at once. In the saving mode, and where the person wants no movement, the surface is just gone.
 */
export function leaveMoving(layer: HTMLElement, { scroller, topLayer = false, host: elsewhere, dress }: Leave = {}): void {
  const doc = layer.ownerDocument, host = elsewhere ?? layer.parentElement
  if (!host || typeof layer.animate !== "function" || !moves(doc) || !doc.defaultView?.matchMedia?.(phoneMediaQuery)?.matches) return
  const top = scroller?.scrollTop ?? 0
  queueMicrotask(() => {
    const kept = layer.isConnected
    if (kept ? !layer.hidden || leaving.has(layer) : !host.isConnected) return
    for (const named of [layer, ...layer.querySelectorAll("[aria-modal]")]) named.removeAttribute("aria-modal")
    layer.inert = true
    layer.setAttribute("aria-hidden", "true")
    layer.dataset.leaving = ""
    const undress = dress?.()
    if (!kept) host.append(layer)
    if (topLayer && layer.showPopover) { layer.popover = "manual"; layer.showPopover() }
    if (scroller && top) scroller.scrollTop = top
    const end = (event: AnimationEvent) => { if (event.target === layer && !event.pseudoElement) gone() }
    const gone = () => {
      clearTimeout(timer)
      leaving.delete(layer)
      layer.removeEventListener("animationend", end)
      if (!kept) { layer.remove(); return }
      layer.inert = false
      layer.removeAttribute("aria-hidden")
      delete layer.dataset.leaving
      undress?.()
    }
    const timer = setTimeout(gone, latest)
    leaving.set(layer, gone)
    layer.addEventListener("animationend", end)
  })
}

/** Frees what a closed surface still shows, once it has moved out; at once where nothing moves. The answer calls it off. */
export function afterLeaving(doc: Document, free: () => void): () => void {
  if (!moves(doc)) { free(); return () => {} }
  const timer = setTimeout(free, latest)
  return () => clearTimeout(timer)
}

/** The surface is opened again while it is still on its way out. */
export function stopLeaving(layer: HTMLElement): void { leaving.get(layer)?.() }

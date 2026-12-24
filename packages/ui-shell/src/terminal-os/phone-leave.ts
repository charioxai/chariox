// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { batteryMode } from "./battery-mode.js"

/** A surface that is gone is taken away by its movement's end, and at the latest after this long (ms). */
const latest = 600
const leaving = new WeakMap<HTMLElement, () => void>()

/** The surfaces that stay in their place when React takes them out, by the element they stand in. */
const held = new WeakMap<Node, Map<Node, () => void>>()

/**
 * React takes `layer` out of the page right after the layout cleanup this is called from. Taken out and put back, everything in it would be laid out
 * again inside the tap (the Rooms list holds small copies of whole Rooms), so for this one time it stays where it is. `taken` tells that React let go.
 */
function holdInPlace(layer: HTMLElement, taken: () => void): void {
  const parent = layer.parentNode!
  const layers = held.get(parent) ?? new Map<Node, () => void>()
  if (!layers.size) {
    held.set(parent, layers)
    const remove = parent.removeChild
    parent.removeChild = function <T extends Node>(child: T): T {
      const letGo = layers.get(child)
      if (!letGo) return remove.call(parent, child) as T
      letGo()
      return child
    }
    queueMicrotask(() => { held.delete(parent); delete (parent as Partial<Node>).removeChild })
  }
  layers.set(layer, taken)
}

/** Not in the saving mode, and not where the person wants no movement. */
const moves = (doc: Document) => batteryMode(doc) !== "saving" && !doc.defaultView?.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches

interface Leave {
  /** Keeps its place. */
  readonly scroller?: HTMLElement
  /** The surface was in the browser's top layer and goes back there. */
  readonly topLayer?: boolean
  /** Where it leaves from when its own parent goes too. */
  readonly host?: HTMLElement
  /** The surface stands under this one, which leaves with it. */
  readonly under?: HTMLElement
  /** Gives the surface the look it leaves with. Returns what takes that look off again. */
  readonly dress?: () => () => void
  /** The surface does not leave after all: its owner still shows it, or it went with all it stood in. */
  readonly stays?: () => void
}

/**
 * A closed phone surface moves out instead of vanishing (row 1394). Call it from the layout cleanup of the surface: React then lets go of `layer`
 * or hides it, and the same element is shown for the length of its movement, without input, focus or name, so the next touch reaches what is below
 * at once. In the saving mode, and where the person wants no movement, the surface is just gone.
 *
 * True: the surface may stay in its place, so its look must stay on until `dress` or `stays` is called. Without it the surface would be laid out once
 * more in between, and a list without its height limit forgets how far it was scrolled.
 */
export function leaveMoving(layer: HTMLElement, { scroller, topLayer = false, host: elsewhere, under, dress, stays }: Leave = {}): boolean {
  const doc = layer.ownerDocument, host = elsewhere ?? layer.parentElement
  if (!host || typeof layer.animate !== "function" || !moves(doc) || !doc.defaultView?.matchMedia?.("(max-width: 700px)")?.matches) return false
  const top = scroller?.scrollTop ?? 0
  let taken = false
  if (!elsewhere) holdInPlace(layer, () => { taken = true })
  queueMicrotask(() => {
    const inPlace = layer.isConnected, kept = inPlace && !taken
    if (kept ? !layer.hidden || leaving.has(layer) : !host.isConnected) { stays?.(); return }
    for (const named of [layer, ...layer.querySelectorAll("[aria-modal]")]) named.removeAttribute("aria-modal")
    layer.inert = true
    layer.setAttribute("aria-hidden", "true")
    layer.dataset.leaving = ""
    const undress = dress?.()
    if (!inPlace) host.insertBefore(layer, under?.parentElement === host ? under : null)
    if (topLayer && layer.showPopover) { layer.popover = "manual"; layer.showPopover() }
    if (scroller && top && !taken) scroller.scrollTop = top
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
  return !elsewhere
}

/** Frees what a closed surface still shows, once it has moved out; at once where nothing moves. The answer calls it off. */
export function afterLeaving(doc: Document, free: () => void): () => void {
  if (!moves(doc)) { free(); return () => {} }
  const timer = setTimeout(free, latest)
  return () => clearTimeout(timer)
}

/** The surface is opened again while it is still on its way out. */
export function stopLeaving(layer: HTMLElement): void { leaving.get(layer)?.() }

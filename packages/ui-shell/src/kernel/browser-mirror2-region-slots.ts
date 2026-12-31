// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { openMirror2RegionSurface, releasePatch, syncRegionLayers } from './browser-mirror2-region-surface.js'
import { compositedSize } from './browser-mirror2-region-composite.js'
import type { Mirror2RegionSlot } from './browser-mirror2-regions.js'
import type { Mirror2Op, Mirror2Packet, Mirror2Record } from './browser-mirror2-types.js'

type LayoutSlot = Mirror2RegionSlot & { readonly layout: readonly [number, number]; readonly composited: readonly [number, number] | null }

const samePatch = (a: readonly [number, number] | null, b: readonly [number, number] | null): boolean =>
  a === b || (a !== null && b !== null && a[0] === b[0] && a[1] === b[1])

const DEPTH = 64

function regionVisible(element: Element, owner: Document): boolean {
  const viewOf = (el: Element): Window | null => el.ownerDocument?.defaultView ?? null
  const ownView = viewOf(element)
  if (!ownView?.getComputedStyle) return true
  const ownStyle = ownView.getComputedStyle(element)
  if (ownStyle.visibility && ownStyle.visibility !== 'visible') return false
  for (let at: Element | null = element, depth = 0, crossedFrame = false; at && depth < DEPTH; depth++) {
    const view = viewOf(at)
    if (view?.getComputedStyle) {
      const style = view.getComputedStyle(at)
      const op = style.opacity
      if (style.display === 'none' || (op !== '' && op !== undefined && Number(op) === 0) || (crossedFrame && style.visibility && style.visibility !== 'visible') || (at !== element && style.contentVisibility === 'hidden')) return false
    }
    const root = at.getRootNode?.() as (Node & { host?: Element }) | undefined
    const nextInDoc: Element | null = (at as Element & { assignedSlot?: Element | null }).assignedSlot ?? at.parentElement ?? (root?.nodeType === 11 ? root.host ?? null : null)
    if (nextInDoc) { at = nextInDoc; crossedFrame = false; continue }
    const frame = view?.frameElement ?? null
    if (!frame || frame.ownerDocument === owner) break
    at = frame
    crossedFrame = true
  }
  return true
}

const SCROLL_SETTLE_MS = 120

function scrollAffects(target: Node, element: Element, owner: Document): boolean {
  let at: Element | null = element
  for (let depth = 0; at && depth < 512; depth++) {
    if (at === target) return true
    const doc: Document | null = at.ownerDocument
    if (!doc || doc === owner) return false
    if (target.nodeType === 9 && doc === target) return true
    const root: (Node & { host?: Element }) | null = typeof at.getRootNode === 'function' ? at.getRootNode() as (Node & { host?: Element }) : null
    const nextInDoc: Element | null = (at as Element & { assignedSlot?: Element | null }).assignedSlot
      ?? at.parentElement
      ?? (root?.nodeType === 11 ? root.host ?? null : null)
    if (nextInDoc) { at = nextInDoc; continue }
    const frame: Element | null = doc.defaultView?.frameElement ?? null
    if (!frame || frame.ownerDocument === owner) return false
    at = frame
  }
  return false
}

type PacketMeta = Pick<Mirror2Packet, 'document_id' | 'sequence' | 'device_scale_factor'>

// renderer-owned slot identity and visibility. Geometry for
// capture/input still comes exclusively from the kernel's admitted Region.
export class Mirror2RegionSlots {
  private ids = new Set<string>()
  private visible = new Map<string, number>()
  private slots = new Map<string, LayoutSlot>()
  private canvasLayouts = new Map<HTMLElement, {value:string;priority:string}>()
  // Intersecting with an empty clipped box: the observer reports no further change when the box gains pixels.
  private empty = new Set<string>()
  private scrollSuspended = new Set<string>()
  private scrollDeferLayout = new Set<string>()
  private scrollSettleTimer?: ReturnType<typeof setTimeout>
  private scrollSettleDue = false
  private recheck?: ReturnType<typeof setTimeout>
  private observer: IntersectionObserver
  private hasPacket = false
  private canvasLayoutDirty = true
  private compositedDirty = new Set<string>()
  private lastPacketMeta: PacketMeta | null = null
  constructor(private subscription: string, private context: {
    owner: Document; record(id: string): Mirror2Record | undefined; node(id: string): Node | undefined
    id(node: Node): string | undefined; bind(doc: Document, canvas: HTMLElement, id: string): () => void
    scrollSyncPending?: () => boolean
  }, private changed: (slots: Mirror2RegionSlot[]) => void) {
    this.observer = new IntersectionObserver(entries => {
      for (const entry of entries) {
        const id = context.id(entry.target)
        if (!id || !this.ids.has(id)) continue
        if (entry.isIntersecting && entry.intersectionRect.width > 0 && entry.intersectionRect.height > 0) { this.visible.set(id, entry.intersectionRect.width * entry.intersectionRect.height); this.empty.delete(id) }
        else { this.visible.delete(id); if (entry.isIntersecting) this.empty.add(id); else this.empty.delete(id) }
      }
      this.publish()
      this.observeEmpty()
    })
  }
  private observeEmpty(): void {
    if (this.recheck || !this.empty.size) return
    this.recheck = setTimeout(() => {
      this.recheck = undefined
      for (const id of this.empty) { const node = this.context.node(id) as Element | undefined; if (!node) continue; this.observer.unobserve(node); this.observer.observe(node) }
    }, 300)
  }
  add(id: string): void { this.ids.add(id); this.canvasLayoutDirty = true; this.observer.observe(this.context.node(id) as Element) }
  remove(id: string): void {
    if (!this.ids.has(id)) return
    const node = this.context.node(id); if (node) this.observer.unobserve(node as Element)
    this.ids.delete(id); this.visible.delete(id); this.empty.delete(id); this.slots.delete(id); this.scrollSuspended.delete(id); this.scrollDeferLayout.delete(id); this.compositedDirty.delete(id)
    if (node) { this.restoreCanvas(node as HTMLElement); releasePatch(node as Element) }
  }
  suspendForScroll(target: Node, settleMs = SCROLL_SETTLE_MS): void {
    const affected: { id: string; uncompositedVideo: boolean }[] = []
    for (const id of this.ids) {
      const node = this.context.node(id)
      if (node && node.nodeType === 1 && scrollAffects(target, node as Element, this.context.owner)) {
        const slot = this.slots.get(id)
        const uncompositedVideo = (node as Element).localName === 'video' && (!slot || slot.composited === null)
        affected.push({ id, uncompositedVideo })
      }
    }
    if (!affected.length) return
    let changed = false
    for (const { id, uncompositedVideo } of affected) {
      // Keep uncomposited <video> slots live during scroll so playback continues without teardown/re-subscribe;
      // composited videos and non-videos still suspend on scroll, while uncomposited videos defer layout reads.
      if (uncompositedVideo) this.scrollDeferLayout.add(id)
      else if (!this.scrollSuspended.has(id)) { this.scrollSuspended.add(id); changed = true }
    }
    this.scrollSettleDue = false
    clearTimeout(this.scrollSettleTimer)
    this.scrollSettleTimer = setTimeout(() => {
      this.scrollSettleTimer = undefined
      this.scrollSettleDue = true
      this.tryResumeScroll()
    }, settleMs)
    // A held still the retired surface leaves follows the scroll itself (watchOverlayMovement) and goes when clipped or off-screen.
    if (changed) this.publish()
  }
  scrollSynced(): void {
    if (this.scrollSettleDue && (this.scrollSuspended.size > 0 || this.scrollDeferLayout.size > 0)) this.tryResumeScroll()
  }
  private tryResumeScroll(): void {
    if ((!this.scrollSuspended.size && !this.scrollDeferLayout.size) || this.context.scrollSyncPending?.()) return
    this.scrollSettleDue = false
    const hadSuspended = this.scrollSuspended.size > 0
    let hadDirtyDeferred = false
    for (const id of this.scrollDeferLayout) {
      if (this.compositedDirty.has(id)) { hadDirtyDeferred = true; break }
    }
    this.scrollSuspended.clear()
    this.scrollDeferLayout.clear()
    if (hadSuspended || hadDirtyDeferred) this.publish()
  }
  retire(): void {
    clearTimeout(this.scrollSettleTimer); this.scrollSettleTimer = undefined; this.scrollSettleDue = false; this.scrollSuspended.clear(); this.scrollDeferLayout.clear(); this.compositedDirty.clear()
    this.slots.clear(); this.changed([])
  }
  reset(): void {
    this.retire(); this.hasPacket = false; this.canvasLayoutDirty = true; this.lastPacketMeta = null; this.observer.disconnect(); this.ids.clear(); this.visible.clear(); this.empty.clear(); clearTimeout(this.recheck); this.recheck = undefined
    this.restoreLayout()
  }
  private restoreCanvas(element: HTMLElement): void {
    const old=this.canvasLayouts.get(element)
    if (!old) return
    if (old.value) element.style.setProperty('display',old.value,old.priority)
    else element.style.removeProperty('display')
    this.canvasLayouts.delete(element)
  }
  private isComposedAncestor(ancestor: Element, element: Element): boolean {
    for (let at: Element | null = element, depth = 0; at && depth < DEPTH; depth++) {
      if (at === ancestor) return true
      const root = at.getRootNode?.() as (Node & { host?: Element }) | undefined
      const nextInDoc: Element | null = (at as Element & { assignedSlot?: Element | null }).assignedSlot ?? at.parentElement ?? (root?.nodeType === 11 ? root.host ?? null : null)
      if (nextInDoc) { at = nextInDoc; continue }
      const frame: Element | null = at.ownerDocument?.defaultView?.frameElement ?? null
      if (!frame || frame.ownerDocument === this.context.owner) break
      at = frame
    }
    return false
  }
  private opAffectsStyle(op: Mirror2Op): boolean {
    if (op.op === 'css' || op.op === 'adopted' || op.op === 'children' || op.op === 'size' || op.op === 'state') return true
    if (op.op !== 'attr') return false
    if (op.name === 'style' || op.name === 'class' || op.name === 'hidden' || op.name === 'open' || this.ids.has(op.id)) return true
    const target = this.context.node(op.id)
    if (!target || target.nodeType !== 1) return false
    const doc = target.ownerDocument
    if (doc && (target === doc.documentElement || target === doc.body)) return true
    for (const id of this.ids) {
      const node = this.context.node(id)
      if (node && node.nodeType === 1 && this.isComposedAncestor(target as Element, node as Element)) return true
    }
    return false
  }
  // Restore before author deltas, then normalize after them. Explicit block,
  // hidden and changing author display rules keep their ordinary semantics.
  // Skip tearing down and re-measuring unchanged canvases on unrelated DOM deltas (e.g. text/HUD ticks).
  restoreLayout(packet?: Mirror2Packet): void {
    if (packet && !packet.reset && !this.canvasLayoutDirty && this.canvasLayouts.size > 0) {
      let mayAffectCanvas = false
      const ops = packet.ops
      if (ops) {
        for (let i = 0; i < ops.length; i += 1) {
          if (this.opAffectsStyle(ops[i]!)) {
            mayAffectCanvas = true
            break
          }
        }
      }
      if (!mayAffectCanvas) return
    }
    this.canvasLayoutDirty = true
    for (const element of this.canvasLayouts.keys()) this.restoreCanvas(element)
  }
  private syncSlot(id: string, element: HTMLElement, layout: [number, number], meta: PacketMeta, measureComposited: boolean): void {
    const old = this.slots.get(id)
    let composited: [number, number] | null
    if (measureComposited) {
      composited = typeof element.getBoundingClientRect === 'function' && element.ownerDocument?.defaultView
        ? (compositedSize(element, layout, this.context.owner) ?? null)
        : null
      this.compositedDirty.delete(id)
    } else {
      composited = old?.composited ? [...old.composited] as [number, number] : null
    }
    if (old && old.device_scale_factor === meta.device_scale_factor && old.layout[0] === layout[0] && old.layout[1] === layout[1] && samePatch(old.composited, composited)) {
      old.sequence = meta.sequence
      return
    }
    const slot: LayoutSlot = { layout, composited, mirror_subscription_id: this.subscription, region_id: id, document_id: meta.document_id, sequence: meta.sequence, size: composited ?? layout, device_scale_factor: meta.device_scale_factor, video: element.localName === 'video',
      // Decided when the surface opens (the kernel retires a lease when the region's compositing changes): a
      // composited region is a patch at its on-screen box, sized to it.
      open: signal => {
        const patch = compositedSize(element, layout, this.context.owner)
        slot.size = patch ?? layout
        return openMirror2RegionSurface(element, slot.size, this.context.owner, (doc, canvas) => this.context.bind(doc, canvas, id), signal, !!patch)
      },
    }
    this.slots.set(id, slot)
  }
  apply(packet: Mirror2Packet): void {
    this.hasPacket = true
    const meta = { document_id: packet.document_id, sequence: packet.sequence, device_scale_factor: packet.device_scale_factor }
    this.lastPacketMeta = meta
    const checkCanvasLayout = this.canvasLayoutDirty || packet.reset === true
    // An indexed scan (no Array.prototype.some): apply runs on every packet.
    let mayAffectStyle = packet.reset === true
    const ops = packet.ops ?? []
    for (let i = 0; !mayAffectStyle && i < ops.length; i++) {
      mayAffectStyle = this.opAffectsStyle(ops[i]!)
    }
    const layerDocs = mayAffectStyle ? new Set<Document>() : null
    // Track only opaque records, never scan a large mirrored document on each
    // heartbeat/key echo. IntersectionObserver avoids synchronous layout reads.
    for (const id of this.ids) {
      const record = this.context.record(id), element = this.context.node(id) as HTMLElement | undefined
      if (!record?.size || !element?.isConnected) continue
      if (layerDocs && element.ownerDocument) layerDocs.add(element.ownerDocument)
      if (checkCanvasLayout && element.localName === 'canvas' && !this.canvasLayouts.has(element) && element.ownerDocument.defaultView?.getComputedStyle(element).display === 'inline') {
        this.canvasLayouts.set(element,{value:element.style.getPropertyValue('display'),priority:element.style.getPropertyPriority('display')})
        element.style.setProperty('display','inline-block','important')
      }
      const layout = [...record.size] as [number, number]
      const old = this.slots.get(id)
      if (mayAffectStyle || !old || old.layout[0] !== layout[0] || old.layout[1] !== layout[1]) this.compositedDirty.add(id)
      // Defer synchronous compositedSize() layout reads for off-screen, scroll-suspended,
      // and scroll-deferred video regions until they become visible and scroll settles.
      const active = this.visible.has(id) && !this.scrollSuspended.has(id) && !this.scrollDeferLayout.has(id)
      this.syncSlot(id, element, layout, meta, active && this.compositedDirty.has(id))
    }
    this.canvasLayoutDirty = false
    this.publish()
    if (layerDocs) for (const doc of layerDocs) syncRegionLayers(doc)
  }
  private publish(): void {
    if (!this.hasPacket) return
    const visibleSlots: LayoutSlot[] = []
    const hidden: Element[] = []
    for (const [id, slot] of this.slots) {
      if (!this.visible.has(id) || this.scrollSuspended.has(id)) continue
      const node = this.context.node(id) as Element | undefined
      if (!node?.isConnected || !regionVisible(node, this.context.owner)) {
        if (node) hidden.push(node)
        continue
      }
      let current = slot
      if (this.compositedDirty.has(id) && !this.scrollDeferLayout.has(id) && this.lastPacketMeta) {
        const record = this.context.record(id)
        if (record?.size) {
          this.syncSlot(id, node as HTMLElement, [...record.size] as [number, number], this.lastPacketMeta, true)
          current = this.slots.get(id) ?? slot
        }
      }
      visibleSlots.push(current)
    }
    if (visibleSlots.length > 1) {
      visibleSlots.sort((a, b) => (this.visible.get(b.region_id) ?? 0) - (this.visible.get(a.region_id) ?? 0))
    }
    this.changed(visibleSlots)
    // Release any held top-layer popover created during close() so invisible / faded-out regions vanish immediately.
    for (const node of hidden) releasePatch(node)
  }
  close(preserve = false): void {
    if (preserve) { this.retire(); this.observer.disconnect(); clearTimeout(this.recheck); this.recheck = undefined }
    else this.reset()
  }
}

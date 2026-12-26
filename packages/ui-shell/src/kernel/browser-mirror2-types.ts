// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// DOM mirror v2 wire (local protocol 503); kernel remains browser authority.
export type Mirror2Kind = 'document' | 'shadow' | 'element' | 'text' | 'frame' | 'mask' | 'tile'
export type Mirror2Form = { value: string; checked: boolean; selected_index: number; selection_start: number | null; selection_end: number | null }
// Protocol 492: UA state with no attribute footprint (records carry non-default values only); 501: custom validity; Row 2423: fullscreen.
export type Mirror2State = { popover_open?: boolean; modal?: boolean; indeterminate?: boolean; defined?: boolean; custom_invalid?: boolean; fullscreen?: boolean }
export type Mirror2Record = {
  id: string; parent: string | null; kind: Mirror2Kind
  tag?: string; ns?: 'svg' | 'math'; attrs?: Record<string, string>; text?: string; css?: string; res?: string
  form?: Mirror2Form; scroll?: [number, number]; size?: [number, number]; display?: string; reason?: string; adopted?: Array<string | { ref: string }>
  css_ref?: string; state?: Mirror2State
  document_mode?: Exclude<Mirror2DocumentMode, 'no-quirks'> // protocol 981: a document's HTML mode (absent: no-quirks); frame documents are built in it
  fragment?: string // protocol 503: a frame document's fragment (its `:target`); the top document's is the header
  deferred?: Mirror2Deferred // protocol 629: an off-screen element whose children follow the viewport
}
// Protocol 629 viewport-first snapshot: the deferred element's native box [x, y, width, height] (document CSS px), the CSS
// height that holds it (null: display none, no box) and its top and bottom margins with the children collapsing through.
export type Mirror2Deferred = [number, number, number, number, number | null, number, number]
export type Mirror2Op =
  /** `continued`: a later part of the first build, not something the page added since. */
  /** `partial`: this container still has unwalked direct children in a later continuation chunk. */
  /** `splice` (`child_splice`): `children` holds only what replaces [first, removed] of the parent's last list. */
  | { op: 'children'; id: string; children: string[]; nodes: Mirror2Record[]; continued?: boolean; partial?: boolean; splice?: [number, number] }
  | { op: 'attr'; id: string; name: string; value: string | null }
  | { op: 'text'; id: string; text: string }
  | { op: 'css'; id: string; css: string; css_ref?: string }
  | { op: 'adopted'; id: string; sheets: Array<string | { ref: string }> }
  | { op: 'form'; id: string; form: Partial<Mirror2Form> }
  | { op: 'scroll'; id: string; scroll: [number, number] }
  | { op: 'size'; id: string; size: [number, number] }
  | { op: 'res'; id: string; res: string | null }
  | { op: 'state'; id: string; state: Mirror2State }
  | { op: 'fragment'; id: string; fragment: string | null }
  /** Unreleased539: native loaded-font descriptors for this document; null while pending. */
  | { op: 'fonts'; id: string; required: string[] | null; absent?: string[] }
  /** The CSS px the page's own scrollbar takes beside this document, measured, and the axes [x, y] whose bar the page hides. */
  | { op: 'gutter'; id: string; width: number; hidden: [boolean, boolean] }
// A slice carries `offset`/`total` (base64 characters); slices of a key arrive in order.
// `retained`: a font this subscription already holds (named by resource_id, no bytes).
export type Mirror2Resource = { key: string; resource_id: string; mime_type: string; data_base64: string; offset?: number; total?: number; retained?: true }
export type Mirror2Tile = { node_id: string; x: number; y: number; width: number; height: number; data_base64: string }
export type Mirror2Selection = { anchor_id: string; anchor_offset: number; focus_id: string; focus_offset: number }
// The page's document mode (HTML "no-quirks", "limited-quirks", "quirks"); the viewer frame is created in the same mode.
export type Mirror2DocumentMode = 'no-quirks' | 'limited-quirks' | 'quirks'
export type Mirror2Packet = {
  /** Initial serialization drained and native main document complete. */
  snapshot_complete?: boolean
  snapshot_viewport_complete?: boolean // protocol 629: every element on screen is serialized; deferred subtrees follow
  /** SHA-256 descriptors whose matching native faces have all failed. Unreleased539 extension. */
  font_failures?: string[]
  wire: 2; subscription_id: string; tab_id: string; generation: number; document_id: string
  sequence: number; base_sequence: number | null; reset: boolean; fallback?: string
  /** Authoritative committed URL for this document (sent on navigation_preview and reset packets). */
  url?: string
  /** Protocol 920: a reset's document mode when it is not no-quirks. */
  document_mode?: Exclude<Mirror2DocumentMode, 'no-quirks'>
  root?: string; nodes?: Mirror2Record[]; ops?: Mirror2Op[]; sheets?: Record<string, string>
  scroll: [number, number]; focused: string | null; selection: Mirror2Selection | null; fragment?: string | null
  /** Whether the page's focused element matches :focus-visible (its browser draws a focus ring there); absent: no ring. */
  focus_visible?: boolean
  /** Y3-C1a: the page's own script takes the wheel (a non-passive wheel listener on window, document, html or body): every wheel goes to the kernel's page; absent: the viewer scrolls its copy. */
  page_wheel?: boolean
  /** Row 486 (local 1015): a mirrored video or audio element of the page plays, muted or not; absent: none plays. */
  media_playing?: boolean
  resources: Mirror2Resource[]; tiles: Mirror2Tile[]; css_width: number; css_height: number; device_scale_factor: 1 | 2
}
// Protocol 489 wire form: a delta omits the binding, its base (sequence - 1),
// header fields equal to the base's and empty lists; a body may travel deflated
// in the subscription's context (`packet_base64`, or `packet` when its bytes arrived raw; fresh context per reset).
export type Mirror2WirePacket = Partial<Mirror2Packet> & { wire: 2; sequence: number; encoding?: 'deflate'; packet_base64?: string; packet?: Uint8Array; packet_bytes?: number }
export type Mirror2Action =
  // B4: a right click reaches the page (mousedown 2, contextmenu, mouseup); Chrome's own menu never opens in the kernel.
  | { kind: 'click'; node_id: string; x: number; y: number; button?: 'middle' | 'right' }
  // B3: the pointer over the page with no button held (hover menus, tooltips, mouseenter/leave), as the kernel's one mouse.
  | { kind: 'move'; node_id: string; x: number; y: number }
  // B3: the viewer's pointer left the page; the kernel's mouse leaves it too (mouseleave, :hover ends).
  | { kind: 'leave' }
  | { kind: 'scroll'; node_id: string; x: number; y: number; delta_x: number; delta_y: number }
  | { kind: 'scroll_to'; node_id: string | null; x: number; y: number }
  | { kind: 'focus'; node_id: string }
  | { kind: 'text'; text: string; node_id?: string }
  | { kind: 'key'; key: string }
  | { kind: 'selection'; anchor_id: string; anchor_offset: number; focus_id: string; focus_offset: number }
  // Protocol 492: focus left this control; a control state committed by the viewer's own UI.
  | { kind: 'blur'; node_id: string }
  | { kind: 'set'; node_id: string; value?: string; checked?: boolean; selected_index?: number }
export type Mirror2ContextMenuInfo = {
  readonly handled: boolean
  readonly link_url?: string
  readonly editable?: boolean
  readonly selection_text?: string
}
export type Mirror2FullscreenOrientation = 'landscape' | 'portrait' | 'any'
export type Mirror2FullscreenState = {
  readonly active: boolean
  readonly orientation: Mirror2FullscreenOrientation
}
export type Mirror2ContextMenuRequest = {
  readonly clientX: number
  readonly clientY: number
  readonly linkUrl?: string
  readonly editable: boolean
  readonly selectionText: string
  readonly canSelectAll: boolean
  readonly targetNodeId?: string
}

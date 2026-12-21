// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Declarative App window footer contract: validated plain JSON from the App over MessagePort,
// rendered strictly as trusted Chariox chrome outside the opaque srcdoc iframe.
import { coded } from "../../user-app-views/native-app-view.js"

export const MAX_FOOTER_ITEMS = 12
export const MAX_FOOTER_LABEL_CHARS = 48
export const MAX_FOOTER_STATUS_CHARS = 120
export const FOOTER_ID_PATTERN = /^[A-Za-z0-9_.:-]{1,64}$/

export const FOOTER_MESSAGE_SET = "chariox.app-view.set-footer"
export const FOOTER_MESSAGE_ACTION = "chariox.app-view.footer-action"

/** Closed subset of shell line icons an App may ask trusted chrome to draw in its footer. */
export const appFooterIcons = [
  "agent",
  "bolt",
  "branch",
  "check",
  "code",
  "copy",
  "download",
  "edit",
  "eye",
  "eye-closed",
  "folder",
  "grid",
  "info",
  "pause",
  "pin",
  "play",
  "plus",
  "search",
  "settings",
  "star",
  "stop",
  "trash",
  "upload",
] as const

export type AppFooterIcon = (typeof appFooterIcons)[number]
const allowedIcons = new Set<string>(appFooterIcons)

export type AppFooterStatusTone = "muted" | "accent" | "danger"
export type AppFooterButtonVariant = "default" | "primary" | "danger"

export type AppFooterItem =
  | { readonly kind: "status"; readonly id?: string; readonly text: string; readonly tone?: AppFooterStatusTone; readonly icon?: AppFooterIcon }
  | { readonly kind: "button"; readonly id: string; readonly label: string; readonly icon?: AppFooterIcon; readonly variant?: AppFooterButtonVariant; readonly disabled?: boolean }
  | { readonly kind: "toggle"; readonly id: string; readonly label: string; readonly pressed: boolean; readonly icon?: AppFooterIcon; readonly disabled?: boolean }
  | { readonly kind: "separator"; readonly id?: string }

export interface AppFooterState {
  readonly items: readonly AppFooterItem[]
}

export interface AppFooterActionEvent {
  readonly id: string
  readonly pressed?: boolean
}

export const emptyAppFooter: AppFooterState = Object.freeze({ items: Object.freeze([]) })

const isPlain = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === "object" && !Array.isArray(value)

function cleanText(value: unknown, maxLength: number, field: string): string {
  if (typeof value !== "string") throw coded("INVALID_FOOTER", `Footer ${field} must be a string`)
  // Strip ASCII control characters so status/labels stay single-line plain text.
  const trimmed = value.replace(/[\u0000-\u001F\u007F]/g, " ").trim()
  if (!trimmed) throw coded("INVALID_FOOTER", `Footer ${field} must not be empty`)
  if (trimmed.length > maxLength) throw coded("INVALID_FOOTER", `Footer ${field} exceeds ${maxLength} characters`)
  return trimmed
}

function readId(value: unknown, required: boolean): string | undefined {
  if (value === undefined) {
    if (required) throw coded("INVALID_FOOTER", "Footer action items require an id")
    return undefined
  }
  if (typeof value !== "string" || !FOOTER_ID_PATTERN.test(value)) {
    throw coded("INVALID_FOOTER", "Footer item id must be 1 to 64 safe characters")
  }
  return value
}

function readIcon(value: unknown): AppFooterIcon | undefined {
  if (value === undefined) return undefined
  if (typeof value !== "string" || !allowedIcons.has(value)) {
    throw coded("INVALID_FOOTER", "Footer icon is not in the Chariox icon set")
  }
  return value as AppFooterIcon
}

function parseFooterItem(raw: unknown, seenActionIds: Set<string>): AppFooterItem {
  if (!isPlain(raw)) throw coded("INVALID_FOOTER", "Footer item must be an object")
  const kind = raw.kind
  if (kind === "separator") {
    const id = readId(raw.id, false)
    return id ? { kind: "separator", id } : { kind: "separator" }
  }
  if (kind === "status") {
    const id = readId(raw.id, false)
    const text = cleanText(raw.text, MAX_FOOTER_STATUS_CHARS, "status text")
    const icon = readIcon(raw.icon)
    const tone = raw.tone === undefined ? undefined : (raw.tone === "muted" || raw.tone === "accent" || raw.tone === "danger" ? raw.tone : null)
    if (tone === null) throw coded("INVALID_FOOTER", "Footer status tone must be muted, accent, or danger")
    return { kind: "status", text, ...(id ? { id } : {}), ...(tone ? { tone } : {}), ...(icon ? { icon } : {}) }
  }
  if (kind === "button") {
    const id = readId(raw.id, true)!
    if (seenActionIds.has(id)) throw coded("INVALID_FOOTER", `Duplicate footer action id: ${id}`)
    seenActionIds.add(id)
    const label = cleanText(raw.label, MAX_FOOTER_LABEL_CHARS, "button label")
    const icon = readIcon(raw.icon)
    const variant = raw.variant === undefined ? undefined : (raw.variant === "default" || raw.variant === "primary" || raw.variant === "danger" ? raw.variant : null)
    if (variant === null) throw coded("INVALID_FOOTER", "Footer button variant must be default, primary, or danger")
    if (raw.disabled !== undefined && typeof raw.disabled !== "boolean") throw coded("INVALID_FOOTER", "Footer button disabled must be a boolean")
    return { kind: "button", id, label, ...(icon ? { icon } : {}), ...(variant ? { variant } : {}), ...(raw.disabled ? { disabled: true } : {}) }
  }
  if (kind === "toggle") {
    const id = readId(raw.id, true)!
    if (seenActionIds.has(id)) throw coded("INVALID_FOOTER", `Duplicate footer action id: ${id}`)
    seenActionIds.add(id)
    const label = cleanText(raw.label, MAX_FOOTER_LABEL_CHARS, "toggle label")
    if (typeof raw.pressed !== "boolean") throw coded("INVALID_FOOTER", "Footer toggle requires a boolean pressed state")
    const icon = readIcon(raw.icon)
    if (raw.disabled !== undefined && typeof raw.disabled !== "boolean") throw coded("INVALID_FOOTER", "Footer toggle disabled must be a boolean")
    return { kind: "toggle", id, label, pressed: raw.pressed, ...(icon ? { icon } : {}), ...(raw.disabled ? { disabled: true } : {}) }
  }
  throw coded("INVALID_FOOTER", "Unknown footer item kind")
}

/** Validates and normalizes a declarative `setFooter({ items })` command from an App. */
export function parseFooterCommand(input: unknown): AppFooterState {
  if (!isPlain(input) || !Array.isArray(input.items)) {
    throw coded("INVALID_FOOTER", "setFooter requires an object with an items array")
  }
  if (input.items.length > MAX_FOOTER_ITEMS) {
    throw coded("INVALID_FOOTER", `Footer may declare at most ${MAX_FOOTER_ITEMS} items`)
  }
  const seenActionIds = new Set<string>()
  const items = input.items.map(item => parseFooterItem(item, seenActionIds))
  return { items }
}

/** Parses a typed MessagePort footer command envelope, or returns null for unrelated messages. */
export function parseFooterMessage(data: unknown): AppFooterState | null {
  if (!isPlain(data)) return null
  if (data.type === FOOTER_MESSAGE_SET) return parseFooterCommand({ items: data.items })
  if (data.type === "chariox.app-view.chrome" && data.command === "setFooter") return parseFooterCommand(data.input)
  return null
}

/** Canonical MessagePort payload sent back to an App when the user activates a declarative footer item. */
export function footerActionMessage(event: AppFooterActionEvent): { readonly type: typeof FOOTER_MESSAGE_ACTION; readonly id: string; readonly pressed?: boolean } {
  return { type: FOOTER_MESSAGE_ACTION, id: event.id, ...(event.pressed !== undefined ? { pressed: event.pressed } : {}) }
}

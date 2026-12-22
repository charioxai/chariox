import {
  isPersonDocAssetKind,
  personDocAssetFits,
  personDocTokenFits,
  type PersonDocAssetKind,
} from "./person-doc-assets.js"
import { isPersonDocPosition } from "./person-doc-position.js"

export type PersonDocOp = "set" | "add" | "remove"
export type PersonDocDevice = "desktop" | "phone"

// What an entry's path writes. `theme` and `dock-app` are add-wins set
// elements (add/remove); every other target is a newest-wins value (set).
export type PersonDocTarget =
  | { readonly kind: "theme"; readonly theme: string }
  | { readonly kind: "theme-name"; readonly theme: string }
  | { readonly kind: "theme-base"; readonly theme: string }
  | { readonly kind: "theme-token"; readonly theme: string; readonly service: string | null; readonly token: string }
  // `themes.<id>.assets.<fonts|cursors|tiles>.<name>`: a file of the theme.
  | { readonly kind: "theme-asset"; readonly theme: string; readonly asset: PersonDocAssetKind; readonly name: string }
  | { readonly kind: "active" }
  | { readonly kind: "override"; readonly theme: string; readonly token: string }
  | { readonly kind: "dock-app"; readonly device: PersonDocDevice; readonly app: string }
  | { readonly kind: "dock-position"; readonly device: PersonDocDevice; readonly app: string }
  | { readonly kind: "layout-field"; readonly device: PersonDocDevice; readonly field: string }

const SEGMENT = /^[A-Za-z0-9_-]+$/

export function personDocTarget(path: string, op: PersonDocOp): PersonDocTarget | null {
  if (typeof path !== "string") return null
  if (op !== "set" && op !== "add" && op !== "remove") return null
  const segments = path.split(".")
  if (!segments.every(segment => SEGMENT.test(segment))) return null
  const target = matchPath(segments)
  if (target === null) return null
  const isElement = target.kind === "theme" || target.kind === "dock-app"
  return isElement === (op !== "set") ? target : null
}

// The add-wins set element a target belongs to. A value written under an
// element counts as an add of it, so an edit keeps an element deleted elsewhere.
export function personDocElement(target: PersonDocTarget): string | null {
  switch (target.kind) {
    case "theme":
    case "theme-name":
    case "theme-base":
    case "theme-token":
    case "theme-asset":
      return `themes.${target.theme}`
    case "dock-app":
    case "dock-position":
      return `layout.${target.device}.dock.apps.${target.app}`
    case "active":
    case "override":
    case "layout-field":
      return null
  }
}

export function personDocValueFits(target: PersonDocTarget, value: unknown): boolean {
  switch (target.kind) {
    case "theme-name":
    case "theme-base":
    case "active":
      return value === null || typeof value === "string"
    case "dock-position":
      return isPersonDocPosition(value)
    case "theme-token":
    case "override":
      return personDocTokenFits(value)
    case "theme-asset":
      return personDocAssetFits(target.asset, value)
    case "theme":
    case "dock-app":
    case "layout-field":
      return true
  }
}

function matchPath(segments: readonly string[]): PersonDocTarget | null {
  const [root, second, third, fourth, fifth, sixth] = segments
  const length = segments.length
  if (root === "themes" && second !== undefined) {
    const theme = second
    if (length === 2) return { kind: "theme", theme }
    if (length === 3 && third === "name") return { kind: "theme-name", theme }
    if (length === 3 && third === "base") return { kind: "theme-base", theme }
    if (length === 5 && third === "tokens" && fourth === "global" && fifth !== undefined) {
      return { kind: "theme-token", theme, service: null, token: fifth }
    }
    if (length === 6 && third === "tokens" && fourth === "services" && fifth !== undefined && sixth !== undefined) {
      return { kind: "theme-token", theme, service: fifth, token: sixth }
    }
    if (length === 5 && third === "assets" && isPersonDocAssetKind(fourth) && fifth !== undefined) {
      return { kind: "theme-asset", theme, asset: fourth, name: fifth }
    }
    return null
  }
  if (root === "appearance") {
    if (length === 2 && second === "active") return { kind: "active" }
    if (length === 4 && second === "overrides" && third !== undefined && fourth !== undefined) {
      return { kind: "override", theme: third, token: fourth }
    }
    return null
  }
  if (root === "layout" && (second === "desktop" || second === "phone") && third !== undefined) {
    const device = second
    if (third === "dock") {
      if (fourth !== "apps" || fifth === undefined) return null
      if (length === 5) return { kind: "dock-app", device, app: fifth }
      if (length === 6 && sixth === "position") return { kind: "dock-position", device, app: fifth }
      return null
    }
    if (length === 3) return { kind: "layout-field", device, field: third }
  }
  return null
}

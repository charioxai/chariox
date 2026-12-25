import { isJsonObject } from "./person-doc-json.js"

// Asset references: a theme's images, fonts, cursors and tile art are files named in the document by their
// content, `{sha256, size, type}`, and kept beside it in each kernel's asset store. Only the shape is checked
// here; the size limits are checked where a file enters, never in a merge. The kernel's
// `apps/kernel/base/src/person_doc/assets.rs` is the same check.
export interface PersonAssetReference {
  // Lowercase hex sha256 of the file's bytes.
  readonly sha256: string
  // Bytes, at least one.
  readonly size: number
  // `image/…` or `font/…`.
  readonly type: string
}

// The three kinds of file a theme holds besides its image tokens, by their path segment.
export type PersonDocAssetKind = "fonts" | "cursors" | "tiles"

const SHA256 = /^[0-9a-f]{64}$/
const MEDIA_TYPE = /^(?:image|font)\/[a-z0-9][a-z0-9.+-]*$/

export function isPersonAssetSha256(value: unknown): value is string {
  return typeof value === "string" && SHA256.test(value)
}

export function isPersonAssetReference(value: unknown): value is PersonAssetReference {
  return isJsonObject(value)
    && hasFields(value, ["sha256", "size", "type"])
    && isPersonAssetSha256(value.sha256)
    && Number.isSafeInteger(value.size) && (value.size as number) > 0
    && typeof value.type === "string" && MEDIA_TYPE.test(value.type)
}

export function isPersonDocAssetKind(segment: string | undefined): segment is PersonDocAssetKind {
  return segment === "fonts" || segment === "cursors" || segment === "tiles"
}

// Null clears it; a tile is a reference, a cursor `{file, hotspot: [x, y]}`, a font `{family, file, weight?}`.
export function personDocAssetFits(kind: PersonDocAssetKind, value: unknown): boolean {
  if (value === null) return true
  if (kind === "tiles") return isPersonAssetReference(value)
  if (!isJsonObject(value) || !isPersonAssetReference(value.file)) return false
  if (kind === "cursors") {
    const hotspot = value.hotspot
    return hasFields(value, ["file", "hotspot"])
      && Array.isArray(hotspot) && hotspot.length === 2
      && hotspot.every(at => Number.isSafeInteger(at) && (at as number) >= 0)
  }
  return (hasFields(value, ["family", "file"]) || hasFields(value, ["family", "file", "weight"]))
    && Object.entries(value).every(([key, field]) => key === "file" || (typeof field === "string" && field.length > 0))
}

// A token value is a JSON object only when it is an asset reference: an image token (`background-image`,
// `<prefix>background-image`) naming a file.
export function personDocTokenFits(value: unknown): boolean {
  return !isJsonObject(value) || isPersonAssetReference(value)
}

// The file an asset or token value names, if it names one. Values were checked when their entries were.
export function personDocReferencedHash(value: unknown): string | null {
  if (!isJsonObject(value)) return null
  const reference = isJsonObject(value.file) ? value.file : value
  return typeof reference.sha256 === "string" ? reference.sha256 : null
}

function hasFields(object: { readonly [key: string]: unknown }, fields: readonly string[]): boolean {
  const keys = Object.keys(object)
  return keys.length === fields.length && fields.every(field => Object.hasOwn(object, field))
}

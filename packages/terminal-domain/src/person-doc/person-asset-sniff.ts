// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Magic-byte content-type sniffing and SVG safety checking for person assets (theme images, fonts, cursors, tiles).
// Pure and deep-importable so cold-load web chunks never pull it in; never trusts filenames or declared MIME types alone.

export type PersonAssetMime =
  | "image/png"
  | "image/jpeg"
  | "image/webp"
  | "image/avif"
  | "image/svg+xml"
  | "font/woff2"
  | "font/woff"
  | "font/ttf"
  | "font/otf"

export type PersonAssetSniffResult =
  | { readonly ok: true; readonly type: PersonAssetMime }
  | { readonly ok: false; readonly message: string }

const ascii = (data: Uint8Array, at: number, text: string): boolean => {
  if (at + text.length > data.length) return false
  for (let index = 0; index < text.length; index++) {
    if (data[at + index] !== text.charCodeAt(index)) return false
  }
  return true
}

const bytesAt = (data: Uint8Array, at: number, expected: readonly number[]): boolean => {
  if (at + expected.length > data.length) return false
  for (let index = 0; index < expected.length; index++) {
    if (data[at + index] !== expected[index]) return false
  }
  return true
}

function isAvif(bytes: Uint8Array): boolean {
  if (bytes.length < 12 || !ascii(bytes, 4, "ftyp")) return false
  const boxSize = ((bytes[0]! << 24) | (bytes[1]! << 16) | (bytes[2]! << 8) | bytes[3]!) >>> 0
  if (boxSize !== 0 && boxSize < 12) return false
  if (ascii(bytes, 8, "avif") || ascii(bytes, 8, "avis")) return true
  const end = Math.min(boxSize === 0 ? bytes.length : boxSize, bytes.length, 4096)
  for (let at = 16; at + 4 <= end; at += 4) {
    if (ascii(bytes, at, "avif") || ascii(bytes, at, "avis")) return true
  }
  return false
}

const PNG_MAGIC = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a] as const
const JPEG_MAGIC = [0xff, 0xd8, 0xff] as const
const TTF_MAGIC = [0x00, 0x01, 0x00, 0x00] as const
const ELF_MAGIC = [0x7f, 0x45, 0x4c, 0x46] as const
const MACHO_BE32_MAGIC = [0xfe, 0xed, 0xfa, 0xce] as const
const MACHO_BE64_MAGIC = [0xfe, 0xed, 0xfa, 0xcf] as const
const MACHO_LE32_MAGIC = [0xce, 0xfa, 0xed, 0xfe] as const
const MACHO_LE64_MAGIC = [0xcf, 0xfa, 0xed, 0xfe] as const
const MACHO_FAT_MAGIC = [0xca, 0xfe, 0xba, 0xbe] as const
const GZIP_MAGIC = [0x1f, 0x8b] as const
const WASM_MAGIC = [0x00, 0x61, 0x73, 0x6d] as const
const UTF8_FATAL_DECODER = new TextDecoder("utf-8", { fatal: true })

function sniffBinaryAsset(bytes: Uint8Array): PersonAssetMime | null {
  if (bytesAt(bytes, 0, PNG_MAGIC)) return "image/png"
  if (bytesAt(bytes, 0, JPEG_MAGIC)) return "image/jpeg"
  if (bytes.length >= 12 && ascii(bytes, 0, "RIFF") && ascii(bytes, 8, "WEBP")) return "image/webp"
  if (isAvif(bytes)) return "image/avif"
  if (ascii(bytes, 0, "wOF2")) return "font/woff2"
  if (ascii(bytes, 0, "wOFF")) return "font/woff"
  if (bytesAt(bytes, 0, TTF_MAGIC) || ascii(bytes, 0, "true")) return "font/ttf"
  if (ascii(bytes, 0, "OTTO")) return "font/otf"
  return null
}

function describeRejectedBinary(bytes: Uint8Array): string | null {
  if (ascii(bytes, 0, "MZ")) return "a Windows executable"
  if (bytesAt(bytes, 0, ELF_MAGIC)) return "an ELF binary"
  if (
    bytesAt(bytes, 0, MACHO_BE32_MAGIC)
    || bytesAt(bytes, 0, MACHO_BE64_MAGIC)
    || bytesAt(bytes, 0, MACHO_LE32_MAGIC)
    || bytesAt(bytes, 0, MACHO_LE64_MAGIC)
    || bytesAt(bytes, 0, MACHO_FAT_MAGIC)
  ) return "a Mach-O or Java binary"
  if (ascii(bytes, 0, "PK\x03\x04") || ascii(bytes, 0, "PK\x05\x06")) return "a ZIP archive"
  if (bytesAt(bytes, 0, GZIP_MAGIC)) return "a gzip archive"
  if (ascii(bytes, 0, "%PDF-")) return "a PDF document"
  if (bytesAt(bytes, 0, WASM_MAGIC)) return "a WebAssembly binary"
  if (ascii(bytes, 0, "GIF87a") || ascii(bytes, 0, "GIF89a")) return "a GIF image"
  if (bytes.length >= 12 && ascii(bytes, 4, "ftyp")) return "an ISO media container"
  return null
}

const MIME_ALIASES: Record<PersonAssetMime, readonly string[]> = {
  "image/png": [],
  "image/jpeg": ["image/jpg", "image/pjpeg"],
  "image/webp": [],
  "image/avif": [],
  "image/svg+xml": [],
  "font/woff2": ["application/font-woff2", "application/x-font-woff2"],
  "font/woff": ["application/font-woff", "application/x-font-woff"],
  "font/ttf": ["application/x-font-ttf", "application/x-font-truetype", "application/font-sfnt", "font/sfnt", "font/truetype"],
  "font/otf": ["application/x-font-opentype", "application/vnd.ms-opentype", "application/font-sfnt", "font/sfnt", "font/opentype"],
}

function normalizeDeclaredType(declaredType: string | undefined): string {
  if (!declaredType) return ""
  const base = declaredType.split(";", 1)[0] ?? ""
  return base.trim().toLowerCase()
}

function declaredMatchesSniffed(declared: string, sniffed: PersonAssetMime): boolean {
  if (declared === "" || declared === sniffed) return true
  if (declared === "image/*" && sniffed.startsWith("image/")) return true
  if (declared === "font/*" && sniffed.startsWith("font/")) return true
  return MIME_ALIASES[sniffed].includes(declared)
}

function skipWhitespace(text: string, at: number): number {
  while (at < text.length) {
    const code = text.charCodeAt(at)
    if (code === 0x20 || code === 0x09 || code === 0x0a || code === 0x0d) at++
    else break
  }
  return at
}

/** Advances past a `<!DOCTYPE ...>` declaration including any `[...]` internal subset; returns -1 if unclosed. */
function endOfDoctype(text: string, start: number): number {
  let at = start + 9
  let bracketDepth = 0
  let quote = 0
  while (at < text.length) {
    const code = text.charCodeAt(at)
    if (quote !== 0) {
      if (code === quote) quote = 0
    } else if (code === 0x22 || code === 0x27) {
      quote = code
    } else if (code === 0x5b) {
      bracketDepth++
    } else if (code === 0x5d) {
      if (bracketDepth > 0) bracketDepth--
    } else if (code === 0x3e && bracketDepth === 0) {
      return at + 1
    }
    at++
  }
  return -1
}

/**
 * Skips optional XML declarations, processing instructions, comments, DOCTYPE and whitespace before the root element.
 * Returns the index of the root element start, or -1 if the preamble is malformed or does not reach a tag.
 */
function rootElementOffset(text: string): number {
  let at = skipWhitespace(text, 0)
  while (at < text.length) {
    if (text.startsWith("<?", at)) {
      const end = text.indexOf("?>", at + 2)
      if (end < 0) return -1
      at = skipWhitespace(text, end + 2)
    } else if (text.startsWith("<!--", at)) {
      const end = text.indexOf("-->", at + 4)
      if (end < 0) return -1
      at = skipWhitespace(text, end + 3)
    } else if (text.slice(at, at + 9).toLowerCase() === "<!doctype") {
      const end = endOfDoctype(text, at)
      if (end < 0) return -1
      at = skipWhitespace(text, end)
    } else {
      return at
    }
  }
  return -1
}

function isSvgRoot(text: string, rootAt: number): boolean {
  if (rootAt < 0 || !text.slice(rootAt, rootAt + 4).toLowerCase().startsWith("<svg")) return false
  const next = text.charAt(rootAt + 4)
  return next === ">" || next === "/" || next === " " || next === "\t" || next === "\n" || next === "\r"
}

function looksLikeHtml(text: string, rootAt: number): boolean {
  const start = skipWhitespace(text, 0)
  if (text.slice(start, start + 64).trimStart().toLowerCase().startsWith("<!doctype html")) return true
  if (rootAt < 0) return false
  return /^<(?:html|head|body|script)(?=[\s/>])/i.test(text.slice(rootAt, rootAt + 16))
}

const NAMED_ENTITIES: Record<string, string> = {
  amp: "&",
  lt: "<",
  gt: ">",
  quot: "\"",
  apos: "'",
  colon: ":",
  tab: "\t",
  newline: "\n",
}

function decodeXmlEntitiesOnce(text: string): string {
  return text.replace(/&(?:#x([0-9a-f]+)|#(\d+)|([a-z]+));?/gi, (match, hex?: string, dec?: string, named?: string) => {
    if (hex !== undefined) {
      const code = Number.parseInt(hex, 16)
      return Number.isFinite(code) && code >= 0 && code <= 0x10ffff ? String.fromCodePoint(code) : ""
    }
    if (dec !== undefined) {
      const code = Number.parseInt(dec, 10)
      return Number.isFinite(code) && code >= 0 && code <= 0x10ffff ? String.fromCodePoint(code) : ""
    }
    if (named !== undefined) {
      const resolved = NAMED_ENTITIES[named.toLowerCase()]
      if (resolved !== undefined) return resolved
    }
    return match
  })
}

function decodeXmlEntities(text: string): string {
  if (!text.includes("&")) return text
  const first = decodeXmlEntitiesOnce(text)
  return first.includes("&") ? decodeXmlEntitiesOnce(first) : first
}

function decodeCssEscapes(css: string): string {
  if (!css.includes("/*") && !css.includes("\\")) return css
  return css
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .replace(/\\([0-9a-f]{1,6})\s?/gi, (_, hex: string) => {
      const code = Number.parseInt(hex, 16)
      return Number.isFinite(code) && code >= 0 && code <= 0x10ffff ? String.fromCodePoint(code) : ""
    })
    .replace(/\\(.)/g, "$1")
}

function stripControls(text: string): string {
  return text.replace(/[\u0000-\u001f]+/g, "")
}

function hasDangerousScheme(value: string): boolean {
  const cleaned = stripControls(value)
  if (/(?:^|[\s("';,])(?:javascript|vbscript)\s*:/i.test(cleaned)) return true
  if (/(?:^|[\s("';,])data\s*:\s*(?:text\s*\/\s*html|application\s*\/\s*xhtml\+xml|text\s*\/\s*javascript|application\s*\/\s*javascript|image\s*\/\s*svg\+xml|text\s*\/\s*xml|application\s*\/\s*xml)\b/i.test(cleaned)) return true
  return false
}

function isExternalUrl(value: string): boolean {
  const cleaned = stripControls(value).trim()
  return /^(?:https?:\/\/|\/\/)/i.test(cleaned)
}

function checkCssSafety(rawCss: string): string | null {
  const css = decodeCssEscapes(rawCss)
  if (/@import\b/i.test(css)) return "SVG stylesheet contains an unsafe @import rule."
  if (/expression\s*\(|-moz-binding\s*:/i.test(css)) return "SVG stylesheet contains unsafe active CSS."
  const urlPattern = /url\s*\(([^)]*)\)/gi
  for (let match = urlPattern.exec(css); match !== null; match = urlPattern.exec(css)) {
    const rawTarget = (match[1] ?? "").trim().replace(/^["']|["']$/g, "")
    const target = stripControls(rawTarget).trim()
    if (target === "" || target.startsWith("#")) continue
    if (hasDangerousScheme(target)) return "SVG stylesheet contains an unsafe script or HTML URI."
    if (isExternalUrl(target)) return "SVG stylesheet references an external URL."
  }
  return null
}

const FORBIDDEN_SVG_ELEMENTS = new Set([
  "script",
  "foreignobject",
  "iframe",
  "embed",
  "object",
  "applet",
  "handler",
  "listener",
  "base",
  "meta",
  "link",
])

const EXTERNAL_URL_ATTRIBUTES = new Set(["href", "src", "action", "formaction", "data"])

function isSpaceAt(text: string, at: number): boolean {
  const code = text.charCodeAt(at)
  if (code <= 0x20) return code === 0x20 || code === 0x09 || code === 0x0a || code === 0x0d || code === 0x0c || code === 0x0b
  return code > 0x7f && /\s/.test(text[at]!)
}

/** Scans an opening SVG tag body (after `<tagName`) and validates every attribute. */
function checkTagAttributes(tagName: string, body: string): string | null {
  let at = 0
  while (at < body.length) {
    while (at < body.length && (body.charCodeAt(at) === 0x2f || isSpaceAt(body, at))) at++
    if (at >= body.length) break
    const nameStart = at
    while (at < body.length) {
      const code = body.charCodeAt(at)
      if (code === 0x3d || code === 0x2f || code === 0x3e || isSpaceAt(body, at)) break
      at++
    }
    const rawName = body.slice(nameStart, at)
    if (rawName === "") { at++; continue }
    while (at < body.length && isSpaceAt(body, at)) at++
    let rawValue = ""
    if (body.charCodeAt(at) === 0x3d) {
      at++
      while (at < body.length && isSpaceAt(body, at)) at++
      const quote = body[at]
      if (quote === "\"" || quote === "'") {
        at++
        const valueStart = at
        const end = body.indexOf(quote, at)
        if (end < 0) return "SVG contains an unclosed attribute value."
        rawValue = body.slice(valueStart, end)
        at = end + 1
      } else {
        const valueStart = at
        while (at < body.length) {
          const code = body.charCodeAt(at)
          if (code === 0x2f || code === 0x3e || isSpaceAt(body, at)) break
          at++
        }
        rawValue = body.slice(valueStart, at)
      }
    }

    const attrLower = rawName.toLowerCase()
    const colon = attrLower.indexOf(":")
    const attrLocal = colon >= 0 ? attrLower.slice(colon + 1) : attrLower
    if (/^on[a-z]+$/.test(attrLower) || /^on[a-z]+$/.test(attrLocal)) {
      return `SVG contains unsafe event handler attribute (${rawName}).`
    }

    const decoded = decodeXmlEntities(rawValue)
    if (hasDangerousScheme(decoded)) {
      return `SVG contains unsafe active script or HTML URI in ${rawName}.`
    }

    if (attrLocal === "attributename") {
      const target = stripControls(decoded).trim().toLowerCase()
      const targetLocal = target.includes(":") ? target.slice(target.indexOf(":") + 1) : target
      if (targetLocal === "href" || /^on[a-z]+$/.test(targetLocal)) {
        return `SVG animation targets an unsafe attribute (${decoded.trim()}).`
      }
    }

    const isXmlns = attrLower === "xmlns" || attrLower.startsWith("xmlns:")
    if (!isXmlns && (attrLocal === "href" || EXTERNAL_URL_ATTRIBUTES.has(attrLower))) {
      if (isExternalUrl(decoded)) {
        return `SVG <${tagName}> references an external URL in ${rawName}.`
      }
    }

    if (!isXmlns && (attrLower === "style" || /url\s*\(/i.test(decoded))) {
      const cssError = checkCssSafety(decoded)
      if (cssError !== null) return cssError
    }
  }
  return null
}

/** Finds the closing `>` of a tag starting at `start` (`<`), respecting quoted attribute values. */
function endOfTag(text: string, start: number): number {
  let quote = 0
  for (let at = start + 1; at < text.length; at++) {
    const code = text.charCodeAt(at)
    if (quote !== 0) {
      if (code === quote) quote = 0
    } else if (code === 0x22 || code === 0x27) {
      quote = code
    } else if (code === 0x3e) {
      return at
    }
  }
  return -1
}

/** Validates an XML `<style>` element's content up to its matching closing tag without letting comments, CDATA, or nested elements bypass checks. */
function scanSvgStyleElement(svg: string, contentStart: number, rawTagName: string): { readonly error: string | null; readonly nextAt: number } {
  const cssParts: string[] = []
  const expectedClose = rawTagName.toLowerCase()
  let at = contentStart
  while (at < svg.length) {
    const open = svg.indexOf("<", at)
    if (open < 0) return { error: "SVG contains an unclosed <style> element.", nextAt: svg.length }
    if (open > at) cssParts.push(decodeXmlEntities(svg.slice(at, open)))

    if (svg.startsWith("<!--", open)) {
      const commentEnd = svg.indexOf("-->", open + 4)
      if (commentEnd < 0) return { error: "SVG contains an unclosed comment.", nextAt: svg.length }
      at = commentEnd + 3
      continue
    }
    if (svg.startsWith("<![CDATA[", open)) {
      const cdataEnd = svg.indexOf("]]>", open + 9)
      if (cdataEnd < 0) return { error: "SVG contains an unclosed CDATA section.", nextAt: svg.length }
      cssParts.push(svg.slice(open + 9, cdataEnd))
      at = cdataEnd + 3
      continue
    }
    if (svg.startsWith("<?", open)) {
      const piEnd = svg.indexOf("?>", open + 2)
      if (piEnd < 0) return { error: "SVG contains an unclosed processing instruction.", nextAt: svg.length }
      if (/^<\?xml-stylesheet\b/i.test(svg.slice(open, piEnd + 2))) {
        return { error: "SVG contains an unsafe <?xml-stylesheet processing instruction.", nextAt: svg.length }
      }
      at = piEnd + 2
      continue
    }
    if (svg.startsWith("</", open)) {
      const closeEnd = svg.indexOf(">", open + 2)
      if (closeEnd < 0) return { error: "SVG contains an unclosed <style> closing tag.", nextAt: svg.length }
      const closingName = svg.slice(open + 2, closeEnd).trim().toLowerCase()
      if (closingName !== expectedClose) {
        return { error: "SVG <style> contains an unexpected closing tag.", nextAt: svg.length }
      }
      return { error: checkCssSafety(cssParts.join("")), nextAt: closeEnd + 1 }
    }
    return { error: "SVG <style> contains an unsafe nested element.", nextAt: svg.length }
  }
  return { error: "SVG contains an unclosed <style> element.", nextAt: svg.length }
}

function svgSafetyFailure(svg: string): string | null {
  let at = 0
  while (at < svg.length) {
    const open = svg.indexOf("<", at)
    if (open < 0) break
    if (svg.startsWith("<!--", open)) {
      const commentEnd = svg.indexOf("-->", open + 4)
      if (commentEnd < 0) return "SVG contains an unclosed comment."
      at = commentEnd + 3
      continue
    }
    if (svg.startsWith("<![CDATA[", open)) {
      const cdataEnd = svg.indexOf("]]>", open + 9)
      if (cdataEnd < 0) return "SVG contains an unclosed CDATA section."
      at = cdataEnd + 3
      continue
    }
    if (svg.startsWith("<?", open)) {
      const piEnd = svg.indexOf("?>", open + 2)
      if (piEnd < 0) return "SVG contains an unclosed processing instruction."
      if (/^<\?xml-stylesheet\b/i.test(svg.slice(open, piEnd + 2))) {
        return "SVG contains an unsafe <?xml-stylesheet processing instruction."
      }
      at = piEnd + 2
      continue
    }
    if (svg.slice(open, open + 9).toLowerCase() === "<!doctype") {
      const docEnd = endOfDoctype(svg, open)
      if (docEnd < 0) return "SVG contains an unclosed DOCTYPE declaration."
      const decl = svg.slice(open, docEnd)
      if (/<!entity\b/i.test(decl)) return "SVG contains an unsafe <!ENTITY declaration."
      if (/\b(?:system|public)\b/i.test(decl) || decl.includes("[") || /(?:https?:\/\/|file:\/\/|\/\/)/i.test(decl)) {
        return "SVG contains an external or inline DTD declaration."
      }
      at = docEnd
      continue
    }
    if (svg.startsWith("</", open)) {
      const closeEnd = svg.indexOf(">", open + 2)
      if (closeEnd < 0) return "SVG contains an unclosed closing tag."
      at = closeEnd + 1
      continue
    }
    if (svg.startsWith("<!", open)) {
      return /^<!entity\b/i.test(svg.slice(open, open + 16))
        ? "SVG contains an unsafe <!ENTITY declaration."
        : "SVG contains an unsafe XML declaration."
    }

    const close = endOfTag(svg, open)
    if (close < 0) return "SVG contains an unclosed element tag."
    const inside = svg.slice(open + 1, close)
    const nameMatch = /^([^\s/>]+)/.exec(inside)
    if (!nameMatch) { at = close + 1; continue }
    const rawTagName = nameMatch[1]!
    const lowerTag = rawTagName.toLowerCase()
    const colon = lowerTag.indexOf(":")
    const localTag = colon >= 0 ? lowerTag.slice(colon + 1) : lowerTag

    if (FORBIDDEN_SVG_ELEMENTS.has(localTag)) {
      return localTag === "script"
        ? "SVG contains active <script> content."
        : `SVG contains unsafe <${rawTagName}> element.`
    }

    const selfClosing = inside.trimEnd().endsWith("/")
    const attrBody = inside.slice(rawTagName.length, selfClosing ? inside.lastIndexOf("/") : inside.length)
    const attrFailure = checkTagAttributes(rawTagName, attrBody)
    if (attrFailure !== null) return attrFailure

    if (localTag === "style" && !selfClosing) {
      const styleScan = scanSvgStyleElement(svg, close + 1, rawTagName)
      if (styleScan.error !== null) return styleScan.error
      at = styleScan.nextAt
      continue
    }

    at = close + 1
  }
  return null
}

function utf8BoundaryAt(bytes: Uint8Array, limit: number): number {
  let end = limit
  if ((bytes[end]! & 0xc0) === 0x80) {
    while (end > 0 && end > limit - 4 && (bytes[end - 1]! & 0xc0) === 0x80) end -= 1
    if (end > 0 && (bytes[end - 1]! & 0xc0) === 0xc0) end -= 1
  }
  return end
}

function sniffSvgOrHtml(bytes: Uint8Array): { readonly kind: "svg"; readonly error: string | null } | { readonly kind: "html" } | null {
  if (bytes.includes(0)) return null
  if (bytes.length > 2048) {
    // Fast pre-check on the leading bytes so a large non-XML file is not decoded in full.
    const headEnd = utf8BoundaryAt(bytes, 2048)
    let head: string
    try {
      head = UTF8_FATAL_DECODER.decode(bytes.subarray(0, headEnd))
    } catch {
      return null
    }
    const trimmedHead = (head.charCodeAt(0) === 0xfeff ? head.slice(1) : head).trimStart()
    if (trimmedHead.length > 0 && !trimmedHead.startsWith("<")) return null
  }

  let text: string
  try {
    text = UTF8_FATAL_DECODER.decode(bytes)
  } catch {
    return null
  }
  if (text.charCodeAt(0) === 0xfeff) text = text.slice(1)
  const rootAt = rootElementOffset(text)
  if (isSvgRoot(text, rootAt)) return { kind: "svg", error: svgSafetyFailure(text) }
  if (looksLikeHtml(text, rootAt)) return { kind: "html" }
  return null
}

/**
 * Validates person-asset bytes by magic bytes (and strict SVG safety rules) instead of trusting a filename or declared MIME type.
 * Returns the canonical sniffed MIME type when valid, or a user-facing refusal reason otherwise.
 */
export function sniffPersonAssetBytes(bytes: Uint8Array, declaredType?: string): PersonAssetSniffResult {
  if (bytes.length === 0) return { ok: false, message: "The file is empty." }

  const declared = normalizeDeclaredType(declaredType)
  let sniffed = sniffBinaryAsset(bytes)
  let foundLabel: string | null = null

  if (sniffed === null) {
    foundLabel = describeRejectedBinary(bytes)
    if (foundLabel === null) {
      const markup = sniffSvgOrHtml(bytes)
      if (markup?.kind === "svg") {
        if (markup.error !== null) return { ok: false, message: markup.error }
        sniffed = "image/svg+xml"
      } else if (markup?.kind === "html") {
        foundLabel = "an HTML document"
      }
    }
  }

  if (sniffed === null) {
    if (foundLabel !== null) {
      return {
        ok: false,
        message: declared ? `File is ${foundLabel}, not ${declared}.` : `File is ${foundLabel}, not a supported image or font.`,
      }
    }
    return {
      ok: false,
      message: declared
        ? `File bytes are not a supported image or font (declared as ${declared}).`
        : "File bytes are not a supported image or font.",
    }
  }

  if (!declaredMatchesSniffed(declared, sniffed)) {
    return { ok: false, message: `File contents are ${sniffed}, not ${declared}.` }
  }

  return { ok: true, type: sniffed }
}

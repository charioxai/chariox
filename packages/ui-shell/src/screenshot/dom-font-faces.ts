// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Web fonts in a DOM capture. The SVG image cannot fetch anything, so a face is drawn only when the
// page declared it, our own origin serves it and it is fully loaded; its bytes are then inlined.
// Everything else (remote, local(), data:, unloaded, script-added or extra descriptors) refuses.
export type FontFaceRule = {baseUrl: string, descriptors: Record<string, string>}
export type LoadedFontFace = {family: string, style: string, weight: string, stretch: string, unicodeRange: string, status: string}
export type EmbeddableFont = {family: string, style: string, weight: string, stretch: string, unicodeRange: string, url: string, mime: string}
export type ReadFontBytes = (url: string) => Promise<{base64: string, size: number} | null>

const allowedDescriptors = new Set(['font-family', 'src', 'font-style', 'font-weight', 'font-stretch', 'unicode-range', 'font-display'])
const mimeByFormat: Record<string, string> = {woff2: 'font/woff2', woff: 'font/woff', truetype: 'font/ttf', opentype: 'font/otf'}
const source = /^url\(\s*(?:"([^"\\()]+)"|([^"'\\()\s]+))\s*\)(?:\s+format\(\s*"?(woff2|woff|truetype|opentype)"?\s*\))?$/
const familyName = /^[A-Za-z0-9][A-Za-z0-9 _-]*$/
const weightValue = /^(?:normal|bold|[1-9][0-9]{0,3})(?: [1-9][0-9]{0,3})?$/
const styleValue = /^(?:normal|italic|oblique(?: -?[0-9]{1,3}deg)?)$/
const stretchValue = /^(?:normal|[0-9]{1,3}%(?: [0-9]{1,3}%)?)$/
const rangeToken = /^U\+(?:[0-9A-F]{1,6}(?:-[0-9A-F]{1,6})?|[0-9A-F?]{1,6})$/
export const maxFontBytes = 1024 * 1024
export const maxFontsBytes = 4 * 1024 * 1024

function range(text: string): string | null {
  const parts: string[] = []
  for (const raw of text.toUpperCase().split(',')) {
    const token = raw.trim()
    if (!rangeToken.test(token)) return null
    const body = token.slice(2)
    let low: number, high: number
    if (body.includes('?')) {
      low = parseInt(body.replace(/\?/g, '0'), 16);high = parseInt(body.replace(/\?/g, 'F'), 16)
    } else {
      const [from, to] = body.split('-');low = parseInt(from!, 16);high = to === undefined ? low : parseInt(to, 16)
    }
    if (high < low || high > 0x10ffff) return null
    parts.push(`U+${low.toString(16)}-${high.toString(16)}`)
  }
  return parts.join(',')
}
const unquote = (text: string) => text.trim().replace(/^(["'])(.*)\1$/, '$2')
const canonicalWeight = (text: string) => text.replace(/\bnormal\b/g, '400').replace(/\bbold\b/g, '700')
const canonicalStretch = (text: string) => text === 'normal' ? '100%' : text
const key = (f: {family: string, style: string, weight: string, stretch: string, unicodeRange: string}) =>
  `${f.family}|${f.style}|${f.weight}|${f.stretch}|${f.unicodeRange}`

function admitRule(rule: FontFaceRule, pageOrigin: string): EmbeddableFont | null {
  const d = rule.descriptors
  for (const name in d) if (Object.prototype.hasOwnProperty.call(d, name) && !allowedDescriptors.has(name)) return null
  const family = unquote(d['font-family'] ?? '')
  const style = d['font-style'] || 'normal', weight = d['font-weight'] || 'normal', stretch = d['font-stretch'] || 'normal'
  const unicodeRange = range(d['unicode-range'] || 'U+0-10FFFF')
  const match = source.exec((d['src'] ?? '').trim())
  if (!familyName.test(family) || !styleValue.test(style) || !weightValue.test(weight) || !stretchValue.test(stretch) || !unicodeRange || !match) return null
  let url: URL
  try {url = new URL(match[1] ?? match[2]!, rule.baseUrl)} catch {return null}
  if (url.origin !== pageOrigin || url.protocol !== 'https:' && url.protocol !== 'http:' || url.username || url.password) return null
  const mime = mimeByFormat[match[3] ?? '']
  if (!mime) return null
  return {family, style, weight: canonicalWeight(weight), stretch: canonicalStretch(stretch), unicodeRange, url: url.href, mime}
}

// Every FontFace in the document must be one of the page's own @font-face rules and be loaded,
// so a script-added face (whose bytes the SVG could not carry) refuses the whole capture.
export function admitFontFaces(rules: FontFaceRule[], faces: LoadedFontFace[], pageOrigin: string): EmbeddableFont[] | null {
  if (faces.length !== rules.length) return null
  const admitted = new Array<EmbeddableFont>(rules.length)
  const unmatched = new Map<string, number>()
  for (let i = 0; i < rules.length; i++) {
    const font = admitRule(rules[i]!, pageOrigin)
    if (!font) return null
    admitted[i] = font
    const fontKey = key(font)
    unmatched.set(fontKey, (unmatched.get(fontKey) ?? 0) + 1)
  }
  for (let i = 0; i < faces.length; i++) {
    const face = faces[i]!
    const unicodeRange = range(face.unicodeRange)
    if (face.status !== 'loaded' || !unicodeRange) return null
    const faceKey = `${unquote(face.family)}|${face.style}|${canonicalWeight(face.weight)}|${canonicalStretch(face.stretch)}|${unicodeRange}`
    const remaining = unmatched.get(faceKey)
    if (!remaining) return null
    if (remaining === 1) unmatched.delete(faceKey)
    else unmatched.set(faceKey, remaining - 1)
  }
  return admitted
}

// A face no text has asked for yet is 'unloaded', which the rules above refuse. Those the page's own rules declare
// (the whole set would be admitted once they were loaded) are the ones to load first; anything else stays refused.
export function facesToLoad(rules: FontFaceRule[], faces: LoadedFontFace[], pageOrigin: string): number[] {
  const unloaded: number[] = []
  const normalized = new Array<LoadedFontFace>(faces.length)
  for (let i = 0; i < faces.length; i++) {
    const face = faces[i]!
    if (face.status === 'unloaded') {
      unloaded.push(i)
      normalized[i] = {...face, status: 'loaded'}
    } else {
      normalized[i] = face
    }
  }
  if (!admitFontFaces(rules, normalized, pageOrigin)) return []
  return unloaded
}

// The admitted faces with their bytes inlined as data URLs; null when a face cannot be read within bounds.
export type EmbeddedFont = EmbeddableFont & {dataUrl: string}
export async function embedFontFaces(fonts: EmbeddableFont[], read: ReadFontBytes): Promise<EmbeddedFont[] | null> {
  const results = await Promise.all(fonts.map(font => read(font.url)))
  const embedded: EmbeddedFont[] = []
  let total = 0
  for (let i = 0; i < fonts.length; i++) {
    const font = fonts[i]!, bytes = results[i]
    if (!bytes || bytes.size > maxFontBytes || (total += bytes.size) > maxFontsBytes) return null
    embedded.push({...font, dataUrl: `data:${font.mime};base64,${bytes.base64}`})
  }
  return embedded
}

// The stylesheet inside the capture's SVG, which cannot fetch the page's font files itself.
export const fontFaceCss = (fonts: EmbeddedFont[]) => fonts.map(font =>
  `@font-face{font-family:"${font.family}";src:url(${font.dataUrl});font-style:${font.style};font-weight:${font.weight};font-stretch:${font.stretch};unicode-range:${font.unicodeRange}}`).join('')

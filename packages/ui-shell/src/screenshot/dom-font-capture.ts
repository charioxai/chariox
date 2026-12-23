// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Browser side of the capture's font policy (dom-font-faces.ts holds the rules): reads the page's
// @font-face rules and FontFaces through the saved primitives and turns them into an inline stylesheet.
import {domPrimitives} from './dom-primitives.js'
import {exactCaptureError} from './dom-geometry-guard.js'
import {admitFontFaces,embedFontFaces,facesToLoad,maxFontBytes,type EmbeddableFont,type EmbeddedFont,type FontFaceRule,type LoadedFontFace} from './dom-font-faces.js'
const fontFaceRule = 5, importRule = 3, groupingRules: Record<number, boolean> = {4: true, 12: true, 0: true}

function readFonts(): {rules: FontFaceRule[], faces: LoadedFontFace[], objects: FontFace[]} {
  const n = domPrimitives!
  const rules: FontFaceRule[] = []
  const walk = (list: CSSRuleList, baseUrl: string) => {
    for (let i = 0; i < n.ruleCount(list); i++) {
      const rule = n.ruleAt(list, i)!, type = n.ruleType(rule)
      if (type === fontFaceRule) {
        const style = n.fontRuleStyle(rule) as CSSStyleDeclaration, descriptors: Record<string, string> = n.createObject(null)
        for (let j = 0; j < n.styleCount(style); j++) {const name = n.styleAt(style, j);descriptors[name] = n.property(style, name)}
        rules.push({baseUrl, descriptors})
      } else if (type === importRule) {
        const sheet = n.importSheet(rule)
        if (sheet) walk(n.rules(sheet), n.sheetHref(sheet) ?? baseUrl)
      } else if (groupingRules[type] && (type !== 0 || n.containerRule(rule))) walk(n.groupRules(rule), baseUrl)
    }
  }
  const documentBase = n.baseUrl(document) as string
  const sheets = n.sheets(document)
  for (let i = 0; i < n.sheetCount(sheets); i++) {const sheet = n.sheetAt(sheets, i)!;walk(n.rules(sheet), n.sheetHref(sheet) ?? documentBase)}
  const adopted = n.adoptedSheets(document)
  for (let i = 0; i < adopted.length; i++) walk(n.rules(adopted[i]!), documentBase)
  const faces: LoadedFontFace[] = [], objects: FontFace[] = []
  n.fontEach(n.fonts(document), (face: FontFace) => {
    objects[objects.length] = face
    faces[faces.length] = {family: n.fontFamily(face), style: n.fontStyle(face), weight: n.fontWeight(face), stretch: n.fontStretch(face), unicodeRange: n.fontRange(face), status: n.fontStatus(face)}
  })
  return {rules, faces, objects}
}

// The page's fonts as embeddable faces, or null when any of them may not be drawn.
export function documentFonts(): EmbeddableFont[] | null {
  const {rules, faces} = readFonts()
  return admitFontFaces(rules, faces, domPrimitives!.pageOrigin)
}

// A face the page declares but no visible text has asked for stays unloaded (a layout without code text never loads the monospace face);
// the policy draws only loaded faces, so the page's own unloaded ones load before the document is verified.
export async function loadDeclaredFonts(): Promise<void> {
  const n = domPrimitives!
  const {rules, faces, objects} = readFonts()
  const indices = facesToLoad(rules, faces, n.pageOrigin)
  if (!indices.length) return
  await n.pinPromise(n.promiseAll(indices.map(index => n.pinPromise(n.fontLoad(objects[index]!)))))
}

// Same-origin font files stay immutable across captures; cache their encoded bytes to avoid re-fetching on every capture.
const fontCache = new Map<string, {base64: string, size: number}>()
const maxCachedFonts = 64

// The faces with their bytes, for the SVG layers and the measurement document; none when the page has no web font.
export async function embedDocumentFonts(fonts: EmbeddableFont[]): Promise<EmbeddedFont[]> {
  const n = domPrimitives!
  const embedded = await embedFontFaces(fonts, async url => {
    const cached = fontCache.get(url)
    if (cached) return cached
    const bytes = await n.fetchBytes(url, maxFontBytes)
    if (bytes) {
      if (fontCache.size >= maxCachedFonts) {
        const oldest = fontCache.keys().next().value
        if (oldest !== undefined) fontCache.delete(oldest)
      }
      fontCache.set(url, bytes)
    }
    return bytes
  })
  if (embedded === null) throw new n.Error(exactCaptureError)
  return embedded
}

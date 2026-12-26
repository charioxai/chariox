// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Loads the shell's own bundled font files from the browser's same-origin cache as CSP-safe data URLs
// so opaque-origin built-in App srcdoc iframes draw in the exact same typeface as the Chariox frame.
import type { AppViewFontFace } from "@chariox/app-view-host/client.mjs"
import { shellFontBase, shellFontFaceSpecs, type ShellFontFaceSpec } from "../fonts.js"

const resolvedFaces = new Map<string, AppViewFontFace>()
const inflightFaces = new Map<string, Promise<AppViewFontFace | null>>()

function bytesToBase64(bytes: Uint8Array): string {
  let out = ""
  const chunk = 0x8000
  for (let i = 0; i < bytes.length; i += chunk) {
    out += String.fromCharCode(...bytes.subarray(i, i + chunk))
  }
  return btoa(out)
}

function wantedShellFontSpecs(tokens?: Readonly<Record<string, string>>): readonly ShellFontFaceSpec[] {
  const uiFont = tokens?.["ui-font"] ?? '"Instrument Sans"'
  const serifFont = tokens?.["serif-font"] ?? ""
  const monoFont = tokens?.["mono-font"] ?? ""
  const combined = `${uiFont} ${serifFont} ${monoFont}`.toLowerCase()
  return shellFontFaceSpecs.filter(spec => combined.includes(spec.family.toLowerCase()))
}

/** Returns already-cached data-URL font faces synchronously plus whether all requested bundled faces were cached. */
export function getCachedBuiltInAppFontFacesState(tokens?: Readonly<Record<string, string>>): {
  readonly faces: readonly AppViewFontFace[]
  readonly complete: boolean
} {
  const specs = wantedShellFontSpecs(tokens)
  const out: AppViewFontFace[] = []
  for (const spec of specs) {
    const hit = resolvedFaces.get(spec.file)
    if (hit) out.push(hit)
  }
  return { faces: out, complete: out.length === specs.length }
}

/** Returns already-cached data-URL font faces synchronously for zero-delay initial App mount. */
export function getCachedBuiltInAppFontFaces(tokens?: Readonly<Record<string, string>>): readonly AppViewFontFace[] {
  return getCachedBuiltInAppFontFacesState(tokens).faces
}

async function fetchOneFace(
  spec: ShellFontFaceSpec,
  viewWindow?: (Window & typeof globalThis) | null,
): Promise<AppViewFontFace | null> {
  const cached = resolvedFaces.get(spec.file)
  if (cached) return cached
  const pending = inflightFaces.get(spec.file)
  if (pending) return pending

  const fetchFn = viewWindow?.fetch?.bind(viewWindow) ?? (typeof fetch === "function" ? fetch : null)
  if (!fetchFn) return null
  const href = `${shellFontBase}${spec.file}`
  const task = fetchFn(href, { mode: "cors", credentials: "same-origin" })
    .then(async res => {
      if (!res.ok) return null
      const buf = await res.arrayBuffer()
      if (buf.byteLength === 0) return null
      const face: AppViewFontFace = {
        family: spec.family,
        dataUrl: `data:${spec.mime};base64,${bytesToBase64(new Uint8Array(buf))}`,
        format: spec.format,
        weight: spec.weight,
        ...(spec.unicodeRange ? { unicodeRange: spec.unicodeRange } : {}),
      }
      resolvedFaces.set(spec.file, face)
      return face
    })
    .catch(() => null)
    .finally(() => {
      inflightFaces.delete(spec.file)
    })

  inflightFaces.set(spec.file, task)
  return task
}

/** Fetches and caches bundled shell fonts needed by the active built-in App typography tokens. */
export async function loadBuiltInAppFontFaces(
  tokens?: Readonly<Record<string, string>>,
  viewWindow?: (Window & typeof globalThis) | null,
): Promise<readonly AppViewFontFace[]> {
  const specs = wantedShellFontSpecs(tokens)
  if (specs.length === 0) return []
  const faces = await Promise.all(specs.map(spec => fetchOneFace(spec, viewWindow)))
  return faces.filter((face): face is AppViewFontFace => face !== null)
}

/** Clears cached font faces (test helper). */
export function resetBuiltInAppFontCacheForTest(): void {
  resolvedFaces.clear()
  inflightFaces.clear()
}

export interface BuiltInAppThemeSink {
  setTheme(theme: import("@chariox/app-view-host/client.mjs").AppViewTheme): Promise<void>
}

/**
 * Coordinates built-in App theme delivery with async shell font loading:
 * - Always fetches any uncached requested faces (even on partial cache hits).
 * - Discards stale deferred font completions whenever a newer theme update supersedes them.
 */
export function createBuiltInAppThemeDeliverer() {
  let latestSeq = 0
  return {
    prepareInitial(theme: import("@chariox/app-view-host/client.mjs").AppViewTheme) {
      const seq = ++latestSeq
      const { faces, complete } = getCachedBuiltInAppFontFacesState(theme.tokens)
      const initialTheme = faces.length > 0 ? { ...theme, fontFaces: faces } : theme
      return { seq, initialTheme, complete }
    },
    completeInitial(
      seq: number,
      baseTheme: import("@chariox/app-view-host/client.mjs").AppViewTheme,
      sink: BuiltInAppThemeSink,
      isActive: () => boolean,
      viewWindow?: (Window & typeof globalThis) | null,
    ): Promise<void> {
      return loadBuiltInAppFontFaces(baseTheme.tokens, viewWindow).then(faces => {
        if (faces.length === 0 || seq !== latestSeq || !isActive()) return
        void sink.setTheme({ ...baseTheme, fontFaces: faces }).catch(() => undefined)
      })
    },
    deliverUpdate(
      theme: import("@chariox/app-view-host/client.mjs").AppViewTheme,
      sinks: readonly BuiltInAppThemeSink[],
      isSinkActive: (sink: BuiltInAppThemeSink) => boolean,
      viewWindow?: (Window & typeof globalThis) | null,
    ): Promise<void> | null {
      const seq = ++latestSeq
      const { faces: cachedFaces, complete } = getCachedBuiltInAppFontFacesState(theme.tokens)
      const immediate = cachedFaces.length > 0 ? { ...theme, fontFaces: cachedFaces } : theme
      for (const sink of sinks) {
        void sink.setTheme(immediate).catch(() => undefined)
      }
      if (complete) return null
      return loadBuiltInAppFontFaces(theme.tokens, viewWindow).then(faces => {
        if (faces.length === 0 || seq !== latestSeq) return
        const completed = { ...theme, fontFaces: faces }
        for (const sink of sinks) {
          if (isSinkActive(sink)) void sink.setTheme(completed).catch(() => undefined)
        }
      })
    },
  }
}

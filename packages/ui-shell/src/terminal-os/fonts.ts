// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The prototype's three typefaces, served from this build's own fonts directory so the shell
// never asks another host for a font. Licences sit beside the files: Instrument Sans is SIL OFL 1.1,
// Bitstream Vera Sans is the unmodified Bitstream Vera licence. The headings' "Newsreader" is
// only a name in the prototype's stack (it never loads it), so they draw in Georgia as there.
const latin = "U+0000-00FF, U+0131, U+0152-0153, U+02BB-02BC, U+02C6, U+02DA, U+02DC, U+0304, U+0308, U+0329, U+2000-206F, U+20AC, U+2122, U+2191, U+2193, U+2212, U+2215, U+FEFF, U+FFFD"
const latinExtended = "U+0100-02BA, U+02BD-02C5, U+02C7-02CC, U+02CE-02D7, U+02DD-02FF, U+0304, U+0308, U+0329, U+1D00-1DBF, U+1E00-1E9F, U+1EF2-1EFF, U+2020, U+20A0-20AB, U+20AD-20C4, U+2113, U+2C60-2C7F, U+A720-A7FF"

export const shellFontFiles = {
  instrumentSansLatin: "instrument-sans-latin.9a91efaa3599a6ef.woff2",
  instrumentSansLatinExtended: "instrument-sans-latin-ext.a7bedd76b981e6cc.woff2",
  bitstreamVeraSansBold: "bitstream-vera-sans-bold.cc037385e4d55bfd.ttf",
  bitstreamVeraSansMono: "bitstream-vera-sans-mono.da4281dc7db17a3d.ttf",
  bitstreamVeraSans: "bitstream-vera-sans.c4c45690b345435b.ttf",
} as const

declare const __CHARIOX_SHELL_FONT_BASE__: string | undefined
// The Cloud page serves the fonts from its origin's /assets/fonts; the standalone page, which any static server
// may host under any path, sets a base relative to itself.
const fontBase = typeof __CHARIOX_SHELL_FONT_BASE__ === "string" ? __CHARIOX_SHELL_FONT_BASE__ : "/assets/fonts/"

const face = (family: string, file: string, format: string, range?: string, weight = 400) =>
  `@font-face { font-family: "${family}"; src: url("${fontBase}${file}") format("${format}"); font-style: normal; font-weight: ${weight}; font-display: swap;${range ? ` unicode-range: ${range};` : ""} }`

export const shellFontFaces = [
  face("Instrument Sans", shellFontFiles.instrumentSansLatinExtended, "woff2", latinExtended),
  face("Instrument Sans", shellFontFiles.instrumentSansLatin, "woff2", latin),
  face("Bitstream Vera Sans", shellFontFiles.bitstreamVeraSans, "truetype"),
  face("Bitstream Vera Sans", shellFontFiles.bitstreamVeraSansBold, "truetype", undefined, 700),
  face("Bitstream Vera Sans Mono", shellFontFiles.bitstreamVeraSansMono, "truetype"),
].join("\n")

/**
 * Fetches the faces a Room's first paint draws in (the shell's Latin text, the agent pane's regular, bold and code) while the
 * terminal loads. Their faces swap (font-display: swap), so a face still loading at the first paint redraws the transcript in it a
 * frame later; a preloaded face is ready, and the same request (same URL and fetch mode) serves the face.
 */
export function preloadShellFonts(document: Document): void {
  for (const file of [shellFontFiles.instrumentSansLatin, shellFontFiles.bitstreamVeraSans, shellFontFiles.bitstreamVeraSansBold, shellFontFiles.bitstreamVeraSansMono]) {
    const href = `${fontBase}${file}`
    if (document.head.querySelector(`link[rel="preload"][href="${href}"]`)) continue
    const link = document.createElement("link")
    link.setAttribute("rel", "preload")
    link.setAttribute("as", "font")
    link.setAttribute("href", href)
    link.setAttribute("crossorigin", "anonymous")
    document.head.append(link)
  }
}

/**
 * Loads every face the shell declares. A face no character has asked for (Latin Extended, in an English UI) would
 * stay "unloaded", and Capture region draws only loaded faces. A failed load leaves the face in "error", which the capture refuses.
 */
export function loadShellFonts(fonts: { forEach(callback: (face: { load(): Promise<unknown> }) => void): void } | undefined): void {
  // A DOM without a font set (the tests' jsdom) declares no faces.
  fonts?.forEach(face => { face.load().catch(() => {}) })
}

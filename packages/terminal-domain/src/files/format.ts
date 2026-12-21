// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { FileFormat } from "./api.js"

// Highlighter language ids (the ones Shiki knows) by lower-case extension; `null` is plain text.
const languageGroups: ReadonlyArray<readonly [language: string | null, extensions: string]> = [
  ["rust", "rs"], ["typescript", "ts mts cts"], ["tsx", "tsx"], ["javascript", "js mjs cjs"], ["jsx", "jsx"], ["python", "py pyi pyw"], ["ruby", "rb rake gemspec"],
  ["go", "go"], ["java", "java"], ["c", "c h"], ["cpp", "cpp cc cxx hpp hh hxx"], ["csharp", "cs"], ["bash", "sh bash zsh"], ["fish", "fish"], ["powershell", "ps1 psm1"],
  ["json", "json"], ["jsonc", "jsonc"], ["json5", "json5"], ["yaml", "yaml yml"], ["toml", "toml"], ["xml", "xml plist xsd xsl"], ["html", "html htm xhtml"], ["css", "css"],
  ["scss", "scss"], ["sass", "sass"], ["less", "less"], ["vue", "vue"], ["svelte", "svelte"], ["graphql", "graphql gql"], ["sql", "sql"], ["lua", "lua"], ["php", "php"],
  ["kotlin", "kt kts"], ["swift", "swift"], ["scala", "scala sc"], ["dart", "dart"], ["r", "r"], ["perl", "pl pm"], ["haskell", "hs"], ["elixir", "ex exs"], ["erlang", "erl"],
  ["clojure", "clj cljs"], ["julia", "jl"], ["zig", "zig"], ["nix", "nix"], ["terraform", "tf tfvars"], ["proto", "proto"], ["objective-c", "m mm"], ["latex", "tex"],
  ["diff", "diff patch"], ["ini", "ini conf cfg"], ["dotenv", "env"], ["csv", "csv"], ["log", "log"], [null, "txt text gitignore gitattributes editorconfig lock"],
]
const languages = new Map(languageGroups.flatMap(([language, extensions]) => extensions.split(" ").map(extension => [extension, language] as const)))
const wholeNames = new Map<string, string | null>([["dockerfile", "docker"], ["makefile", "make"], ["gnumakefile", "make"], ["cmakelists.txt", "cmake"], ["gemfile", "ruby"], ["rakefile", "ruby"], [".bashrc", "bash"], [".zshrc", "bash"], [".profile", "bash"], [".bash_profile", "bash"], ["readme", null], ["license", null]])
const markdownExtensions = new Set(["md", "markdown", "mdown"])

// Labels for binary files known by name when the first bytes say nothing.
const binaryExtensions = new Map<string, string>(Object.entries({
  mp4: "MP4 video", m4v: "MP4 video", mov: "QuickTime video", webm: "WebM video", mkv: "Matroska video", avi: "AVI video", mp3: "MP3 audio", wav: "WAV audio", flac: "FLAC audio", ogg: "Ogg media", m4a: "MPEG-4 audio",
  exe: "Windows executable", dll: "Windows library", so: "Shared library", dylib: "Shared library", bin: "Binary data", iso: "Disk image", dmg: "Disk image", jar: "Java archive", class: "Java class",
  ttf: "TrueType font", otf: "OpenType font", woff: "Web font", woff2: "Web font", psd: "Photoshop document", sqlite: "SQLite database", db: "Database", wasm: "WebAssembly module",
  zip: "ZIP archive", gz: "gzip archive", tgz: "gzip archive", tar: "tar archive", "7z": "7-Zip archive", rar: "RAR archive", xz: "xz archive", bz2: "bzip2 archive", zst: "Zstandard archive",
}))
const officeExtensions = new Map<string, string>(Object.entries({ docx: "Word document", xlsx: "Excel workbook", pptx: "PowerPoint presentation", odt: "OpenDocument text", ods: "OpenDocument spreadsheet", odp: "OpenDocument presentation", epub: "EPUB book", jar: "Java archive", apk: "Android package" }))

const SIG_PNG = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a] as const
const SIG_JPEG = [0xff, 0xd8, 0xff] as const
const SIG_BMP_ZERO = [0, 0, 0, 0] as const
const SIG_ICO = [0, 0, 1, 0] as const
const SIG_GZIP = [0x1f, 0x8b] as const
const SIG_7Z = [0x37, 0x7a, 0xbc, 0xaf, 0x27, 0x1c] as const
const SIG_XZ = [0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00] as const
const SIG_ZSTD = [0x28, 0xb5, 0x2f, 0xfd] as const
const SIG_ELF = [0x7f, 0x45, 0x4c, 0x46] as const
const SIG_CAFEBABE = [0xca, 0xfe, 0xba, 0xbe] as const
const SIG_MACHO_1 = [0xfe, 0xed, 0xfa, 0xce] as const
const SIG_MACHO_2 = [0xfe, 0xed, 0xfa, 0xcf] as const
const SIG_MACHO_3 = [0xce, 0xfa, 0xed, 0xfe] as const
const SIG_MACHO_4 = [0xcf, 0xfa, 0xed, 0xfe] as const
const SIG_WASM = [0x00, 0x61, 0x73, 0x6d] as const
const SIG_OLE = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1] as const
const SIG_MKV = [0x1a, 0x45, 0xdf, 0xa3] as const
const SIG_MP3_SYNC = [0xff, 0xfb] as const
const SIG_TTF = [0x00, 0x01, 0x00, 0x00] as const

function ascii(head: Uint8Array, at: number, text: string): boolean {
  if (at + text.length > head.length) return false
  for (let i = 0; i < text.length; i += 1) {
    if (head[at + i] !== text.charCodeAt(i)) return false
  }
  return true
}

function bytesAt(head: Uint8Array, at: number, values: readonly number[]): boolean {
  if (at + values.length > head.length) return false
  for (let i = 0; i < values.length; i += 1) {
    if (head[at + i] !== values[i]) return false
  }
  return true
}

function extensionOf(name: string): string {
  const dot = name.lastIndexOf(".")
  return dot < 0 || dot === name.length - 1 ? "" : name.slice(dot + 1).toLowerCase()
}

/** The image or document the first bytes say it is, or null. */
function bySignature(name: string, head: Uint8Array): FileFormat | null {
  const image = (mime: string): FileFormat => ({ kind: "image", mime })
  const binary = (type: string): FileFormat => ({ kind: "binary", type })
  const extension = extensionOf(name)
  if (bytesAt(head, 0, SIG_PNG)) return image("image/png")
  if (bytesAt(head, 0, SIG_JPEG)) return image("image/jpeg")
  if (ascii(head, 0, "GIF87a") || ascii(head, 0, "GIF89a")) return image("image/gif")
  if (ascii(head, 0, "RIFF") && ascii(head, 8, "WEBP")) return image("image/webp")
  if (ascii(head, 0, "BM") && head.length >= 14 && bytesAt(head, 6, SIG_BMP_ZERO)) return image("image/bmp")
  if (bytesAt(head, 0, SIG_ICO) && head.length >= 6 && (head[4]! | head[5]!) > 0) return image("image/x-icon")
  if (ascii(head, 4, "ftyp") && (ascii(head, 8, "avif") || ascii(head, 8, "avis"))) return image("image/avif")
  if (ascii(head, 0, "%PDF-")) return { kind: "pdf" }
  if (ascii(head, 0, "PK\x03\x04") || ascii(head, 0, "PK\x05\x06")) return binary(officeExtensions.get(extension) ?? "ZIP archive")
  if (bytesAt(head, 0, SIG_GZIP)) return binary("gzip archive")
  if (ascii(head, 257, "ustar")) return binary("tar archive")
  if (bytesAt(head, 0, SIG_7Z)) return binary("7-Zip archive")
  if (bytesAt(head, 0, SIG_XZ)) return binary("xz archive")
  if (ascii(head, 0, "BZh") && head.length > 3 && head[3]! >= 0x31 && head[3]! <= 0x39) return binary("bzip2 archive")
  if (bytesAt(head, 0, SIG_ZSTD)) return binary("Zstandard archive")
  if (ascii(head, 0, "Rar!\x1a\x07")) return binary("RAR archive")
  if (bytesAt(head, 0, SIG_ELF)) return binary("ELF executable")
  if (bytesAt(head, 0, SIG_CAFEBABE) && head.length >= 8) return binary(((head[4]! << 24) | (head[5]! << 16) | (head[6]! << 8) | head[7]!) >>> 0 >= 45 ? "Java class" : "Mach-O executable")
  if (bytesAt(head, 0, SIG_MACHO_1) || bytesAt(head, 0, SIG_MACHO_2) || bytesAt(head, 0, SIG_MACHO_3) || bytesAt(head, 0, SIG_MACHO_4)) return binary("Mach-O executable")
  if (ascii(head, 0, "SQLite format 3\0")) return binary("SQLite database")
  if (bytesAt(head, 0, SIG_WASM)) return binary("WebAssembly module")
  if (bytesAt(head, 0, SIG_OLE)) return binary("Microsoft Office document")
  if (ascii(head, 0, "RIFF") && ascii(head, 8, "WAVE")) return binary("WAV audio")
  if (ascii(head, 0, "RIFF") && ascii(head, 8, "AVI ")) return binary("AVI video")
  if (ascii(head, 4, "ftyp")) return binary(ascii(head, 8, "qt  ") ? "QuickTime video" : "MP4 video")
  if (bytesAt(head, 0, SIG_MKV)) return binary("Matroska or WebM video")
  if (ascii(head, 0, "ID3") || bytesAt(head, 0, SIG_MP3_SYNC)) return binary("MP3 audio")
  if (ascii(head, 0, "OggS")) return binary("Ogg media")
  if (ascii(head, 0, "fLaC")) return binary("FLAC audio")
  if (ascii(head, 0, "wOFF") || ascii(head, 0, "wOF2")) return binary("Web font")
  if (bytesAt(head, 0, SIG_TTF) || ascii(head, 0, "OTTO")) return binary("Font")
  if (ascii(head, 0, "8BPS")) return binary("Photoshop document")
  return null
}

const svgTextDecoder = new TextDecoder()
const startsSvg = (head: Uint8Array): boolean => /^\s*(?:<\?xml[^>]*\?>\s*)?(?:<!--[\s\S]*?-->\s*)*(?:<!DOCTYPE svg[^>]*>\s*)?<svg[\s>]/i.test(svgTextDecoder.decode(head.subarray(0, 1024)).replace(/^﻿/, ""))

/** Text when the bytes decode as UTF-8 without NULs and with hardly any control characters. */
function looksLikeText(head: Uint8Array): boolean {
  let controls = 0
  for (const byte of head) {
    if (byte === 0) return false
    if (byte < 0x20 && byte !== 0x09 && byte !== 0x0a && byte !== 0x0d && byte !== 0x0c && byte !== 0x08 && byte !== 0x1b) controls++
  }
  if (controls * 100 > head.length) return false
  // `stream` keeps a multi-byte character cut by the end of the head from counting as invalid.
  try { new TextDecoder("utf-8", { fatal: true }).decode(head, { stream: true }); return true } catch { return false }
}

/** Format of a file from its name and first bytes. */
export function detectFormat(name: string, head: Uint8Array): FileFormat {
  const extension = extensionOf(name)
  const lower = name.toLowerCase()
  const hasNul = head.includes(0)
  const named = lower.startsWith(".env") ? "dotenv" : wholeNames.has(lower) ? wholeNames.get(lower)! : languages.has(extension) ? languages.get(extension)! : undefined
  // A name that says text is believed unless the bytes cannot be text (a `.ts` video has NULs).
  if (!hasNul) {
    if (markdownExtensions.has(extension)) return { kind: "markdown" }
    if (extension === "svg" && (head.length === 0 || startsSvg(head))) return { kind: "image", mime: "image/svg+xml" }
    if (named !== undefined) return { kind: "text", language: named }
  }
  const signed = bySignature(name, head)
  if (signed) return signed
  if (startsSvg(head)) return { kind: "image", mime: "image/svg+xml" }
  const label = binaryExtensions.get(extension)
  if (head.length === 0) return label ? { kind: "binary", type: label } : { kind: "text", language: null }
  if (looksLikeText(head)) return { kind: "text", language: null }
  return { kind: "binary", type: label ?? "Binary data" }
}

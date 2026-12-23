// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { FileFormat } from "./api.js"
import { detectFormat } from "./format.js"

const bytes = (...values: number[]) => new Uint8Array(values)
const text = (value: string) => new TextEncoder().encode(value)
const withAt = (at: number, value: string, size = 600) => { const out = new Uint8Array(size); out.set(text(value), at); out[size - 1] = 1; return out }

test("detectFormat: the name of a text file gives its highlighter language", () => {
  const table: Array<[string, string | null]> = [
    ["main.rs", "rust"], ["a.ts", "typescript"], ["a.tsx", "tsx"], ["a.js", "javascript"], ["a.mjs", "javascript"], ["a.cjs", "javascript"], ["a.jsx", "jsx"], ["a.py", "python"], ["a.rb", "ruby"],
    ["a.go", "go"], ["A.java", "java"], ["a.c", "c"], ["a.h", "c"], ["a.cpp", "cpp"], ["a.hpp", "cpp"], ["a.cs", "csharp"], ["a.sh", "bash"], ["a.bash", "bash"], ["a.zsh", "bash"], ["a.fish", "fish"],
    ["a.json", "json"], ["a.yaml", "yaml"], ["a.yml", "yaml"], ["Cargo.toml", "toml"], ["a.xml", "xml"], ["a.html", "html"], ["a.css", "css"], ["a.scss", "scss"], ["notes.txt", null], ["a.log", "log"],
    ["a.csv", "csv"], ["a.ini", "ini"], ["a.conf", "ini"], [".env", "dotenv"], [".env.local", "dotenv"], ["Dockerfile", "docker"], ["Makefile", "make"], ["a.sql", "sql"], ["a.lua", "lua"], ["a.php", "php"],
    ["a.kt", "kotlin"], ["a.swift", "swift"], ["MAIN.RS", "rust"], ["a.tar.ts", "typescript"], [".bashrc", "bash"], [".gitignore", null],
  ]
  for (const [name, language] of table) assert.deepEqual(detectFormat(name, text("hello\n")), { kind: "text", language }, name)
  assert.deepEqual(detectFormat("README.md", text("# hi")), { kind: "markdown" })
  assert.deepEqual(detectFormat("a.markdown", text("# hi")), { kind: "markdown" })
  assert.deepEqual(detectFormat("empty.rs", new Uint8Array(0)), { kind: "text", language: "rust" })
})

test("detectFormat: the first bytes give images, documents and binary types whatever the name says", () => {
  const png = bytes(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13)
  const table: Array<[string, Uint8Array, FileFormat]> = [
    ["a.png", png, { kind: "image", mime: "image/png" }],
    ["noext", png, { kind: "image", mime: "image/png" }],
    ["a.txt", png, { kind: "image", mime: "image/png" }],
    ["a.jpg", bytes(0xff, 0xd8, 0xff, 0xe0, 0, 0x10), { kind: "image", mime: "image/jpeg" }],
    ["a.gif", text("GIF89a\x01\x00"), { kind: "image", mime: "image/gif" }],
    ["a.webp", Uint8Array.from([...text("RIFF"), 1, 0, 0, 0, ...text("WEBPVP8 ")]), { kind: "image", mime: "image/webp" }],
    ["a.bmp", Uint8Array.from([0x42, 0x4d, 1, 2, 3, 4, 0, 0, 0, 0, 54, 0, 0, 0, 40]), { kind: "image", mime: "image/bmp" }],
    ["a.ico", bytes(0, 0, 1, 0, 2, 0, 16, 16), { kind: "image", mime: "image/x-icon" }],
    ["a.svg", text('<svg xmlns="http://www.w3.org/2000/svg"></svg>'), { kind: "image", mime: "image/svg+xml" }],
    ["noext", text('<?xml version="1.0"?>\n<svg width="1"></svg>'), { kind: "image", mime: "image/svg+xml" }],
    ["a.pdf", text("%PDF-1.7\n%\xe2\xe3"), { kind: "pdf" }],
    ["a.zip", text("PK\x03\x04\x14\x00"), { kind: "binary", type: "ZIP archive" }],
    ["a.docx", text("PK\x03\x04\x14\x00"), { kind: "binary", type: "Word document" }],
    ["a.gz", bytes(0x1f, 0x8b, 8, 0), { kind: "binary", type: "gzip archive" }],
    ["a.tar", withAt(257, "ustar"), { kind: "binary", type: "tar archive" }],
    ["a.7z", bytes(0x37, 0x7a, 0xbc, 0xaf, 0x27, 0x1c, 0), { kind: "binary", type: "7-Zip archive" }],
    ["prog", bytes(0x7f, 0x45, 0x4c, 0x46, 2, 1, 1), { kind: "binary", type: "ELF executable" }],
    ["prog", bytes(0xcf, 0xfa, 0xed, 0xfe, 7, 0, 0, 1), { kind: "binary", type: "Mach-O executable" }],
    ["fat", bytes(0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 2), { kind: "binary", type: "Mach-O executable" }],
    ["A.class", bytes(0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 61), { kind: "binary", type: "Java class" }],
    ["a.db", text("SQLite format 3\0"), { kind: "binary", type: "SQLite database" }],
    ["a.wasm", bytes(0, 0x61, 0x73, 0x6d, 1, 0, 0, 0), { kind: "binary", type: "WebAssembly module" }],
    ["a.doc", bytes(0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1), { kind: "binary", type: "Microsoft Office document" }],
    ["clip.ts", bytes(0x47, 0x40, 0, 0x10, 0, 0, 0xb0), { kind: "binary", type: "Binary data" }],
    ["clip.mp4", Uint8Array.from([0, 0, 0, 0x18, ...text("ftypmp42")]), { kind: "binary", type: "MP4 video" }],
  ]
  for (const [name, head, expected] of table) assert.deepEqual(detectFormat(name, head), expected, name)
})

test("detectFormat: an unknown name is text when the bytes are UTF-8 without NULs, binary otherwise", () => {
  assert.deepEqual(detectFormat("data", text("héllo wörld\n日本語\n")), { kind: "text", language: null })
  assert.deepEqual(detectFormat("data", text("ansi \x1b[31mred\x1b[0m\tx\r\n")), { kind: "text", language: null })
  assert.deepEqual(detectFormat("data", new Uint8Array(0)), { kind: "text", language: null })
  assert.deepEqual(detectFormat("data", text("café").subarray(0, 4)), { kind: "text", language: null }, "a character cut by the end of the head is fine")
  assert.deepEqual(detectFormat("data", bytes(0x68, 0x69, 0)), { kind: "binary", type: "Binary data" })
  assert.deepEqual(detectFormat("data", bytes(0xff, 0xfe, 0xfd, 0xfc, 0x80, 0x81)), { kind: "binary", type: "Binary data" })
  assert.deepEqual(detectFormat("data", Uint8Array.from({ length: 200 }, (_, index) => index % 4 === 0 ? 1 : 65)), { kind: "binary", type: "Binary data" })
  assert.deepEqual(detectFormat("data.json", bytes(0, 1, 2, 3)), { kind: "binary", type: "Binary data" })
})

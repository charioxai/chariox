// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId } from "../platform/kernel-link.js"
import { FakeKernel } from "./fake-kernel.testing.js"
import { KernelFilesModel } from "./kernel-files.js"

const setup = (content: string | Uint8Array) => {
  const kernel = new FakeKernel()
  kernel.put("/home/me/t.txt", content)
  const size = kernel.bytes("/home/me/t.txt")!.length
  return { kernel, size, files: new KernelFilesModel("k1" as KernelId, kernel.send, { pollMs: 5 }) }
}
const requestedBytes = (kernel: FakeKernel) => kernel.reads.reduce((sum, read) => sum + read.length, 0)

async function allPages(files: KernelFilesModel, size: number, pageBytes: number) {
  const first = await files.textPage("/home/me/t.txt", size, 0, pageBytes)
  const pages = [first]
  for (let index = 1; index < first.pages; index++) pages.push(await files.textPage("/home/me/t.txt", size, index, pageBytes))
  return pages
}

test("FILES-09 a page holds whole lines, and consecutive pages join without a gap or a repeated line", async () => {
  const lines = Array.from({ length: 200 }, (_, index) => `line ${index} ${"x".repeat(index % 17)}`)
  const content = lines.join("\n") + "\n"
  const { files, size } = setup(content)
  for (const pageBytes of [1, 7, 50, 333, 1000, size, size + 10]) {
    const pages = await allPages(files, size, pageBytes)
    assert.equal(pages.length, Math.max(1, Math.ceil(size / pageBytes)))
    assert.equal(pages.map(page => page.text).join(""), content, `pageBytes ${pageBytes}`)
    let at = 0
    for (const page of pages) {
      if (page.text === "") continue
      assert.equal(page.startOffset, at, `pageBytes ${pageBytes}: contiguous`)
      if (pageBytes >= 50) assert.ok(page.text.endsWith("\n") || page.endOffset === size, "lines shorter than the look-ahead stay whole")
      assert.equal(new TextEncoder().encode(page.text).length, page.endOffset - page.startOffset)
      at = page.endOffset
    }
    assert.equal(at, size)
  }
})

test("FILES-09 a page starts at the first line that begins inside it and ends with the last line that begins inside it", async () => {
  const { files, size } = setup("aaaa\nbbbb\ncccc\ndddd\n")
  assert.equal(size, 20)
  // bytes 0-6: "aaaa\nbb" -> the line that begins in it is "aaaa\n" and "bbbb\n"
  const first = await files.textPage("/home/me/t.txt", size, 0, 7)
  assert.deepEqual({ text: first.text, start: first.startOffset, end: first.endOffset, pages: first.pages }, { text: "aaaa\nbbbb\n", start: 0, end: 10, pages: 3 })
  // bytes 7-13: the partial "bb\n" belongs to the page before; "cccc\n" begins at 10
  const second = await files.textPage("/home/me/t.txt", size, 1, 7)
  assert.deepEqual({ text: second.text, start: second.startOffset, end: second.endOffset }, { text: "cccc\n", start: 10, end: 15 })
  // a page that starts exactly at a line start keeps that line
  const exact = await files.textPage("/home/me/t.txt", size, 1, 5)
  assert.deepEqual({ text: exact.text, start: exact.startOffset }, { text: "bbbb\n", start: 5 })
})

test("FILES-09 a file without a trailing newline ends its last page at the end of the file", async () => {
  const { files, size } = setup("one\ntwo\nthree")
  const pages = await allPages(files, size, 5)
  assert.equal(pages.map(page => page.text).join(""), "one\ntwo\nthree")
  assert.equal(pages.at(-1)!.endOffset, size)
  const single = await files.textPage("/home/me/t.txt", size, 0, 1000)
  assert.deepEqual({ text: single.text, end: single.endOffset, pages: single.pages }, { text: "one\ntwo\nthree", end: 13, pages: 1 })
})

test("FILES-09 an empty file is one empty page; a page past the end is refused", async () => {
  const { files } = setup("")
  assert.deepEqual(await files.textPage("/home/me/t.txt", 0, 0, 100), { index: 0, pages: 1, startOffset: 0, endOffset: 0, text: "" })
  await assert.rejects(files.textPage("/home/me/t.txt", 0, 1, 100), /there is no page 2/)
  await assert.rejects(files.textPage("/home/me/t.txt", 10, 0, 0), /at least one byte/)
})

test("FILES-09 a line longer than a page is split at the page boundary and no byte is lost", async () => {
  const content = "short\n" + "y".repeat(300) + "\nend\n"
  const { files, size } = setup(content)
  const pages = await allPages(files, size, 40)
  assert.equal(pages.map(page => page.text).join(""), content)
  assert.equal(pages[0]!.text, content.slice(0, 40))
  assert.ok(pages.every(page => page.endOffset - page.startOffset <= 80))
  assert.equal(pages.at(-1)!.endOffset, size)
})

test("FILES-09 multi-byte characters decode whole, and invalid bytes do not fail the page", async () => {
  const { files, size } = setup("héllo\n日本語\nwörld\n")
  const pages = await allPages(files, size, 4)
  assert.equal(pages.map(page => page.text).join(""), "héllo\n日本語\nwörld\n")
  const bad = setup(Uint8Array.from([0x61, 0xff, 0x62, 0x0a, 0x63, 0x0a]))
  assert.equal((await bad.files.textPage("/home/me/t.txt", bad.size, 0, 100)).text, "a�b\nc\n")
})

test("FILES-09 a 5 MB file read at its start asks the kernel for about one page, not the file", async () => {
  const line = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcd\n"
  const content = line.repeat(Math.ceil(5_000_000 / line.length))
  const { kernel, files, size } = setup(content)
  const pageBytes = 256 * 1024
  const first = await files.textPage("/home/me/t.txt", size, 0, pageBytes)
  assert.equal(first.pages, Math.ceil(size / pageBytes))
  assert.ok(first.text.length >= pageBytes && first.text.length < pageBytes + line.length)
  assert.ok(requestedBytes(kernel) <= pageBytes + 4096 + 1, `asked for ${requestedBytes(kernel)} bytes`)
  kernel.reads.length = 0
  const middle = await files.textPage("/home/me/t.txt", size, 9, pageBytes)
  assert.ok(requestedBytes(kernel) <= pageBytes + 1 + 4096, `asked for ${requestedBytes(kernel)} bytes`)
  assert.ok(middle.startOffset >= 9 * pageBytes && middle.startOffset < 9 * pageBytes + line.length)
  assert.equal(middle.text.length, middle.endOffset - middle.startOffset)
  assert.ok(middle.text.startsWith("0123456789abcdef"))
  const last = await files.textPage("/home/me/t.txt", size, first.pages - 1, pageBytes)
  assert.equal(last.endOffset, size)
})

const joined = (pages: readonly { text: string; startOffset: number; endOffset: number }[], size: number, what: string) => {
  let at = 0
  for (const page of pages) { assert.equal(page.startOffset, at, `${what}: contiguous at ${at}`); at = page.endOffset }
  assert.equal(at, size, `${what}: the last page reaches the last byte`)
}
const wordsWithWideCharacters = (length: number) => { let out = ""; for (let at = 0; out.length < length; at++) out += ["é", "日本", "😀", "ab", "{\"k\":", "ü,"][at % 6]!; return out }

test("FILES-09 a 2 MiB minified single-line file shows in full across its pages, and Go to end reaches the last byte", async () => {
  const content = wordsWithWideCharacters(2 * 1024 * 1024)
  const { kernel, files, size } = setup(content)
  const pageBytes = 256 * 1024
  const pages = await allPages(files, size, pageBytes)
  assert.equal(pages.length, Math.ceil(size / pageBytes))
  assert.equal(pages.map(page => page.text).join(""), content)
  joined(pages, size, "2 MiB")
  assert.ok(pages.every(page => page.endOffset - page.startOffset <= 2 * pageBytes))
  assert.ok(pages.every(page => !page.text.includes("\uFFFD")), "no multi-byte character is cut at a page edge")
  assert.ok(kernel.reads.every(read => read.length <= 65536))
  const last = await files.textPage("/home/me/t.txt", size, pages.length - 1, pageBytes)
  assert.equal(last.endOffset, size)
  assert.ok(content.endsWith(last.text) && last.text.length > 0)
})

test("FILES-09 long lines mixed with short ones: pages join exactly, short lines keep their alignment, characters stay whole", async () => {
  const lines = ["# header", wordsWithWideCharacters(700_000), "a", "bb", wordsWithWideCharacters(90_000), "", "日本語", wordsWithWideCharacters(33_333), "tail"]
  const content = lines.join("\n")
  const { kernel, files, size } = setup(content)
  for (const pageBytes of [999, 4096, 65_536, 100_001, 300_000]) {
    kernel.reads.length = 0
    const pages = await allPages(files, size, pageBytes)
    assert.equal(pages.map(page => page.text).join(""), content, `pageBytes ${pageBytes}`)
    joined(pages, size, `pageBytes ${pageBytes}`)
    assert.ok(pages.every(page => !page.text.includes("\uFFFD")), `pageBytes ${pageBytes}: whole characters`)
    const bound = pageBytes + Math.min(256 * 1024, pageBytes) + 1
    for (const page of pages) assert.ok(page.endOffset - page.startOffset <= bound, `pageBytes ${pageBytes}: a page stays within ${bound}`)
  }
  // A short line is never cut: it lies inside one page.
  const bytes = new TextEncoder().encode(content)
  const pages = await allPages(files, size, 65_536)
  let at = 0
  for (const line of lines) {
    const length = new TextEncoder().encode(line).length
    if (length <= 65_536) assert.ok(pages.some(page => page.startOffset <= at && at + length <= page.endOffset), `the line at ${at} is whole in one page`)
    at += length + 1
  }
  assert.equal(at - 1, bytes.length)
})

test("FILES-09 one page asks the kernel for its bytes and a bounded look-ahead only", async () => {
  const content = wordsWithWideCharacters(2 * 1024 * 1024)
  const { kernel, files, size } = setup(content)
  const pageBytes = 128 * 1024
  for (const index of [0, 5, 15]) {
    kernel.reads.length = 0
    const page = await files.textPage("/home/me/t.txt", size, index, pageBytes)
    assert.ok(requestedBytes(kernel) <= pageBytes + Math.min(256 * 1024, pageBytes) + 1, `page ${index}: asked for ${requestedBytes(kernel)} bytes`)
    assert.ok(page.text.length > 0)
  }
  const tiny = setup("x".repeat(600_000))
  tiny.kernel.reads.length = 0
  const page = await tiny.files.textPage("/home/me/t.txt", tiny.size, 3, 1000)
  assert.deepEqual([page.startOffset, page.endOffset, page.text.length], [3000, 4000, 1000])
  assert.ok(requestedBytes(tiny.kernel) <= 2001)
})

for (const remaining of [0, 12, 24]) test(`FILES-09 a file truncated to ${remaining} bytes after stat rejects the page so it can be restatted`, async () => {
  const { kernel, files, size } = setup("x".repeat(100))
  kernel.put("/home/me/t.txt", "x".repeat(remaining))
  const readRange = files.readRange.bind(files)
  let reads = 0
  files.readRange = async (...args) => {
    assert.ok(++reads <= 3, "the page repeatedly read EOF without settling")
    return readRange(...args)
  }
  await assert.rejects(files.textPage("/home/me/t.txt", size, remaining === 24 ? 2 : 0, 10), /file changed.*[Rr]eload/)
  assert.equal(reads, 1, "a short initial read stops immediately")
  const current = await files.stat("/home/me/t.txt")
  assert.equal(current.size, remaining)
  const fresh = await files.textPage("/home/me/t.txt", current.size!, 0, 10)
  assert.equal(fresh.endOffset, Math.min(remaining, 10))
})

test("FILES-09 EOF reached only during look-ahead rejects instead of repeatedly reading without progress", async () => {
  const { kernel, files, size } = setup("x".repeat(40_000))
  const readRange = files.readRange.bind(files)
  let reads = 0
  files.readRange = async (...args) => {
    assert.ok(++reads <= 3, "the page repeatedly read EOF without settling")
    const bytes = await readRange(...args)
    if (reads === 1) kernel.put("/home/me/t.txt", "")
    return bytes
  }
  await assert.rejects(files.textPage("/home/me/t.txt", size, 0, 10_000), /file changed.*[Rr]eload/)
  assert.equal(reads, 2, "the first no-progress look-ahead read stops the scan")
})

import assert from "node:assert/strict"
import { chmod, mkdtemp, rm, truncate, writeFile } from "node:fs/promises"
import { existsSync } from "node:fs"
import { tmpdir } from "node:os"
import { delimiter, join } from "node:path"
import test from "node:test"

import { packAppPackage, runAppDeveloperCommand } from "./app-developer.js"
import { openExternalUrl } from "./external-url.js"
import { defaultKernelEndpoint } from "./native-tui/launch-environment.js"
import {
  localAttachmentPath,
  preparePromptAttachmentsForSubmit,
} from "./prompt-attachment-transfer.js"

test("openExternalUrl rejects non-http(s) schemes, leading-dash flags, and control chars without spawning OS opener", { skip: process.platform === "win32" }, async () => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-cli-w2-exturl-"))
  const record = join(dir, "invoked.txt")
  const helper = join(dir, process.platform === "darwin" ? "open" : "xdg-open")
  const prevPath = process.env.PATH
  try {
    await writeFile(helper, `#!/bin/sh\necho invoked > '${record}'\n`)
    await chmod(helper, 0o700)
    process.env.PATH = `${dir}${delimiter}${prevPath ?? ""}`

    for (const bad of [
      "file:///etc/passwd",
      "javascript:alert(1)",
      "-a Calculator",
      "https://example.com/\nnewline",
      "https://example.com/\0nul",
    ]) {
      assert.equal(await openExternalUrl(bad), false, `expected ${JSON.stringify(bad)} to be rejected`)
    }
    await new Promise((resolve) => setTimeout(resolve, 100))
    assert.equal(existsSync(record), false, "OS opener must never be spawned for rejected URLs")
  } finally {
    if (prevPath === undefined) delete process.env.PATH
    else process.env.PATH = prevPath
    await rm(dir, { recursive: true, force: true })
  }
})

test("prompt-attachment-transfer rejects NUL paths, directories, and oversized files before reading into memory", async () => {
  assert.equal(localAttachmentPath("/tmp/a\0b.txt"), null)

  const dir = await mkdtemp(join(tmpdir(), "chariox-cli-w2-attach-"))
  try {
    await assert.rejects(
      () => preparePromptAttachmentsForSubmit(
        [{ url: dir, mime: "text/plain", filename: "dir" }],
        { inlineLocalFiles: true },
      ),
      /must be a regular file/,
    )

    const hugeFile = join(dir, "huge.bin")
    await writeFile(hugeFile, "")
    await truncate(hugeFile, 33 * 1024 * 1024)
    await assert.rejects(
      () => preparePromptAttachmentsForSubmit(
        [{ url: hugeFile, mime: "application/octet-stream", filename: "huge.bin" }],
        { inlineLocalFiles: true },
      ),
      /exceeds maximum inline size/,
    )
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
})

test("app-developer rejects null pack results and JSON array envelopes cleanly", async () => {
  await assert.rejects(
    () => packAppPackage(
      { bundle: "/tmp/b", manifest: "/tmp/m", output: "/tmp/o.cxapp" },
      {
        locateBinary: async () => "/bin/true",
        execute: async () => ({ status: 0, stdout: JSON.stringify({ ok: true, result: null }) }),
      },
    ),
    /App package tool returned an invalid pack result/,
  )

  await assert.rejects(
    () => runAppDeveloperCommand(
      ["inspect", "/tmp/a.cxapp"],
      {
        locateBinary: async () => "/bin/true",
        execute: async () => ({ status: 0, stdout: "[]" }),
        write: () => {},
      },
    ),
    /App package tool returned an invalid response/,
  )
})

test("launch-environment defaultKernelEndpoint ignores blank URL, brackets IPv6 hosts, and validates ports", () => {
  const prevUrl = process.env.CHARIOX_KERNEL_URL
  const prevHost = process.env.CHARIOX_KERNEL_HOST
  const prevPort = process.env.CHARIOX_KERNEL_PORT
  try {
    process.env.CHARIOX_KERNEL_URL = "   "
    process.env.CHARIOX_KERNEL_HOST = "::1"
    process.env.CHARIOX_KERNEL_PORT = "43119"
    assert.equal(defaultKernelEndpoint(), "ws://[::1]:43119/kernel")

    delete process.env.CHARIOX_KERNEL_URL
    process.env.CHARIOX_KERNEL_HOST = "127.0.0.1"
    assert.throws(
      () => defaultKernelEndpoint("99999"),
      /between 1 and 65535/,
    )
  } finally {
    if (prevUrl === undefined) delete process.env.CHARIOX_KERNEL_URL
    else process.env.CHARIOX_KERNEL_URL = prevUrl
    if (prevHost === undefined) delete process.env.CHARIOX_KERNEL_HOST
    else process.env.CHARIOX_KERNEL_HOST = prevHost
    if (prevPort === undefined) delete process.env.CHARIOX_KERNEL_PORT
    else process.env.CHARIOX_KERNEL_PORT = prevPort
  }
})

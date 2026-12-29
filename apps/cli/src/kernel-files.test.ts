// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { createHash, randomBytes } from "node:crypto"
import { chmod, chown, mkdtemp, open, readFile, readdir, rm, stat, symlink, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import type { WebSocket } from "ws"
import { FILE_CHUNK_BYTES, MIN_WINDOW } from "./kernel-file-window.js"
import { filesRequestTimeoutSeconds, runKernelsCommand } from "./kernels-command.js"
import { fakeKernelFiles, replyWith, serveKernelFiles, startFakeKernel, type FakeKernel, type FakeKernelFrame, type FakeKernelFiles } from "./fake-unix-kernel.test-support.js"

const CHUNK = FILE_CHUNK_BYTES
const sha256 = (bytes: Buffer) => createHash("sha256").update(bytes).digest("hex")

// Runs the command as an agent would and returns what it printed and how it ended.
async function chariox(argv: string[]) {
  const stdout: string[] = []
  const stderr: string[] = []
  const log = console.log
  const write = process.stderr.write
  console.log = (line: string) => { stdout.push(line) }
  process.stderr.write = ((chunk: string) => { stderr.push(chunk); return true }) as typeof process.stderr.write
  process.exitCode = undefined
  try { await runKernelsCommand(argv) } finally {
    console.log = log
    process.stderr.write = write
  }
  const exit = process.exitCode ?? 0
  process.exitCode = undefined
  return { stdout: stdout.join("\n"), stderr: stderr.join(""), exit }
}

async function withRig(run: (rig: { kernel: FakeKernel; store: FakeKernelFiles; dir: string; socket: string[] }) => Promise<void>, wrap?: (serve: ReturnType<typeof serveKernelFiles>) => Parameters<typeof startFakeKernel>[0]) {
  const store = fakeKernelFiles()
  const serve = serveKernelFiles(store)
  const kernel = await startFakeKernel(wrap ? wrap(serve) : serve)
  const dir = await mkdtemp(join(tmpdir(), "chx-files-"))
  try { await run({ kernel, store, dir, socket: ["--timeout", "5", "--socket", kernel.path] }) } finally {
    await kernel.close()
    await rm(dir, { recursive: true, force: true })
  }
}

const requestsOf = (kernel: FakeKernel, name: string) => kernel.frames.filter((frame: FakeKernelFrame) => name in frame.request).map(frame => frame.request[name] as Record<string, unknown>)

test("put sends 64 KiB chunks in order on one connection, each carrying the total size and sha256", async () => {
  await withRig(async ({ kernel, store, dir, socket }) => {
    const content = randomBytes(2 * CHUNK + CHUNK / 2)
    await writeFile(join(dir, "big.bin"), content)
    const result = await chariox(["files", "put", ...socket, join(dir, "big.bin"), "/srv/big.bin"])
    assert.equal(result.exit, 0, result.stderr)
    assert.deepEqual(store.files.get("/srv/big.bin"), content)
    const writes = requestsOf(kernel, "WriteKernelFile")
    assert.deepEqual(writes.map(write => write.offset), [0, CHUNK, 2 * CHUNK])
    assert.match(String(writes[0]!.upload_id), /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/)
    assert.equal(new Set(writes.map(write => write.upload_id)).size, 1, "one attempt owns the full concurrent window")
    for (const write of writes) assert.deepEqual([write.total_size, write.sha256, write.overwrite], [content.length, sha256(content), false])
    const printed = JSON.parse(result.stdout)
    assert.deepEqual([printed.path, printed.size, printed.sha256, printed.bytes_sent_or_received, printed.resumed_from], ["/srv/big.bin", content.length, sha256(content), content.length, 0])
    assert.equal(typeof printed.elapsed_ms, "number")
    assert.equal(store.sockets.size, 1, "one connection for the whole transfer")
  })
})

test("put continues at the partial size the target reports and starts over when that partial cannot belong to this file", async () => {
  await withRig(async ({ kernel, store, dir, socket }) => {
    const content = randomBytes(2 * CHUNK + 10)
    await writeFile(join(dir, "f.bin"), content)
    store.partials.set("/srv/f.bin", content.subarray(0, CHUNK + 7))
    const resumed = await chariox(["files", "put", ...socket, join(dir, "f.bin"), "/srv/f.bin"])
    assert.equal(resumed.exit, 0, resumed.stderr)
    assert.deepEqual(requestsOf(kernel, "WriteKernelFile").map(write => write.offset), [CHUNK + 7, 2 * CHUNK + 7])
    assert.deepEqual(store.files.get("/srv/f.bin"), content)
    assert.equal(JSON.parse(resumed.stdout).resumed_from, CHUNK + 7)
    assert.ok(requestsOf(kernel, "WriteKernelFile").every(write => write.upload_id === "00000000-0000-0000-0000-000000000001"), "resume carries the stat identity on every chunk")
    assert.equal(JSON.parse(resumed.stdout).bytes_sent_or_received, content.length - CHUNK - 7)

    const before = kernel.frames.length
    store.partials.set("/srv/g.bin", randomBytes(content.length + 1))
    const restarted = await chariox(["files", "put", ...socket, join(dir, "f.bin"), "/srv/g.bin"])
    assert.equal(restarted.exit, 0, restarted.stderr)
    assert.deepEqual(kernel.frames.slice(before).flatMap(frame => "WriteKernelFile" in frame.request ? [(frame.request.WriteKernelFile as { offset: number }).offset] : []), [0, CHUNK, 2 * CHUNK])
    assert.deepEqual(store.files.get("/srv/g.bin"), content)
    const restartIds = kernel.frames.slice(before).flatMap(frame => "WriteKernelFile" in frame.request ? [(frame.request.WriteKernelFile as { upload_id: string }).upload_id] : [])
    assert.equal(new Set(restartIds).size, 1)
    assert.notEqual(restartIds[0], "00000000-0000-0000-0000-000000000001", "a new upload has a fresh attempt identity")
  })
})

test("put passes the kernel's refusal through with its code and needs --overwrite to replace", async () => {
  await withRig(async ({ store, dir, socket }) => {
    await writeFile(join(dir, "f.txt"), "new")
    store.files.set("/srv/f.txt", Buffer.from("old"))
    const refused = await chariox(["files", "put", ...socket, join(dir, "f.txt"), "/srv/f.txt"])
    assert.equal(refused.exit, 1)
    assert.equal(JSON.parse(refused.stderr).error.code, "file_exists")
    assert.match(JSON.parse(refused.stderr).error.message, /send overwrite/)
    assert.equal(store.files.get("/srv/f.txt")?.toString(), "old")
    const replaced = await chariox(["files", "put", ...socket, "--overwrite", join(dir, "f.txt"), "/srv/f.txt"])
    assert.equal(replaced.exit, 0, replaced.stderr)
    assert.equal(store.files.get("/srv/f.txt")?.toString(), "new")
  })
})

test("put names a local file that is missing or not a file", async () => {
  await withRig(async ({ kernel, dir, socket }) => {
    for (const [local, code] of [[join(dir, "nope"), "file_not_found"], [dir, "file_not_a_file"]] as const) {
      const result = await chariox(["files", "put", ...socket, local, "/srv/x"])
      assert.equal(JSON.parse(result.stderr).error.code, code)
    }
    assert.equal(kernel.frames.length, 0)
  })
})

test("get downloads in 64 KiB chunks, verifies the sha256 of what it wrote and leaves no partial file", async () => {
  await withRig(async ({ kernel, store, dir, socket }) => {
    const content = randomBytes(2 * CHUNK + CHUNK / 2)
    store.files.set("/srv/big.bin", content)
    const result = await chariox(["files", "get", ...socket, "/srv/big.bin", join(dir, "big.bin")])
    assert.equal(result.exit, 0, result.stderr)
    assert.deepEqual(await readFile(join(dir, "big.bin")), content)
    assert.deepEqual(await readdir(dir), ["big.bin"])
    assert.deepEqual(requestsOf(kernel, "StatKernelFile"), [{ path: "/srv/big.bin", with_sha256: true }, { path: "/srv/big.bin", with_sha256: false }])
    assert.deepEqual(requestsOf(kernel, "ReadKernelFile").map(read => [read.offset, read.length]), [[0, CHUNK], [CHUNK, CHUNK], [2 * CHUNK, CHUNK / 2]])
    const printed = JSON.parse(result.stdout)
    assert.deepEqual([printed.path, printed.size, printed.sha256, printed.bytes_sent_or_received, printed.resumed_from], [join(dir, "big.bin"), content.length, sha256(content), content.length, 0])
    assert.equal(store.sockets.size, 1, "one connection for the whole transfer")
  })
})

test("get refuses an existing local file unless --overwrite and asks nothing first", async () => {
  await withRig(async ({ kernel, store, dir, socket }) => {
    store.files.set("/srv/f.txt", Buffer.from("remote"))
    await writeFile(join(dir, "f.txt"), "local")
    const refused = await chariox(["files", "get", ...socket, "/srv/f.txt", join(dir, "f.txt")])
    assert.equal(JSON.parse(refused.stderr).error.code, "file_exists")
    assert.match(JSON.parse(refused.stderr).error.message, /--overwrite/)
    assert.equal(await readFile(join(dir, "f.txt"), "utf8"), "local")
    assert.equal(kernel.frames.length, 0)
    const replaced = await chariox(["files", "get", ...socket, "--overwrite", "/srv/f.txt", join(dir, "f.txt")])
    assert.equal(replaced.exit, 0, replaced.stderr)
    assert.equal(await readFile(join(dir, "f.txt"), "utf8"), "remote")
  })
})

// Runs `during` on the first chunk request, while the download is half done.
const duringDownload = (during: () => Promise<void>) => (serve: ReturnType<typeof serveKernelFiles>) => {
  let first = true
  return (socket: WebSocket, frame: FakeKernelFrame) => {
    if (first && "ReadKernelFile" in frame.request) {
      first = false
      void during().then(() => serve(socket, frame))
      return
    }
    serve(socket, frame)
  }
}

test("get keeps the unfinished download private and a replaced file keeps its own permissions", async () => {
  let dir = ""
  let partialMode = 0
  await withRig(async ({ store, dir: rigDir, socket }) => {
    dir = rigDir
    store.files.set("/srv/f.txt", Buffer.from("remote"))
    await writeFile(join(dir, "f.txt"), "local")
    await chmod(join(dir, "f.txt"), 0o600)
    const result = await chariox(["files", "get", ...socket, "--overwrite", "/srv/f.txt", join(dir, "f.txt")])
    assert.equal(result.exit, 0, result.stderr)
    assert.equal((await stat(join(dir, "f.txt"))).mode & 0o777, 0o600, "a 0600 file stays 0600 when it is replaced")
  }, duringDownload(async () => { partialMode = (await stat(join(dir, "f.txt.chariox-partial"))).mode & 0o777 }))
  assert.equal(partialMode, 0o600, "nobody else can read the bytes while they arrive")
})

test("get never replaces a file that appeared while it downloaded, unless --overwrite was given", async () => {
  let dir = ""
  await withRig(async ({ store, dir: rigDir, socket }) => {
    dir = rigDir
    store.files.set("/srv/f.txt", Buffer.from("remote"))
    const result = await chariox(["files", "get", ...socket, "/srv/f.txt", join(dir, "f.txt")])
    assert.equal(JSON.parse(result.stderr).error.code, "file_exists")
    assert.equal(await readFile(join(dir, "f.txt"), "utf8"), "someone else's data")
  }, duringDownload(async () => { await writeFile(join(dir, "f.txt"), "someone else's data") }))
})

test("get keeps no final file and no partial when the bytes do not match the source's sha256", async () => {
  // A kernel that flips one bit of every chunk it sends.
  const corrupting = (serve: ReturnType<typeof serveKernelFiles>) => (socket: WebSocket, frame: FakeKernelFrame) => {
    const send = socket.send.bind(socket)
    socket.send = ((text: string) => {
      const message = JSON.parse(text)
      const chunk = message.response?.KernelFileChunk
      if (chunk) {
        const bytes = Buffer.from(chunk.data_base64, "base64")
        bytes[0] = bytes[0]! ^ 1
        chunk.data_base64 = bytes.toString("base64")
      }
      send(JSON.stringify(message))
    }) as typeof socket.send
    serve(socket, frame)
  }
  await withRig(async ({ store, dir, socket }) => {
    store.files.set("/srv/f.bin", randomBytes(CHUNK + 3))
    const result = await chariox(["files", "get", ...socket, "/srv/f.bin", join(dir, "f.bin")])
    assert.equal(JSON.parse(result.stderr).error.code, "file_hash_mismatch")
    assert.equal(result.exit, 1)
    assert.deepEqual(await readdir(dir), [])
  }, corrupting)
})

test("get resumes an interrupted download from its .chariox-partial file", async () => {
  await withRig(async ({ kernel, store, dir, socket }) => {
    const content = randomBytes(2 * CHUNK + 10)
    store.files.set("/srv/f.bin", content)
    await writeFile(join(dir, "f.bin.chariox-partial"), content.subarray(0, CHUNK + 5), { mode: 0o600 })
    const result = await chariox(["files", "get", ...socket, "/srv/f.bin", join(dir, "f.bin")])
    assert.equal(result.exit, 0, result.stderr)
    assert.deepEqual(requestsOf(kernel, "ReadKernelFile").map(read => read.offset), [CHUNK + 5, 2 * CHUNK + 5])
    assert.deepEqual(await readFile(join(dir, "f.bin")), content)
    assert.deepEqual(await readdir(dir), ["f.bin"])
    assert.equal(JSON.parse(result.stdout).resumed_from, CHUNK + 5)
    assert.equal(JSON.parse(result.stdout).bytes_sent_or_received, content.length - CHUNK - 5)
  })
})

// EA2-45: the download's staging name is predictable, so a link or another user's file planted there
// must neither be written through nor have its bytes and owner kept.
test("get never writes through a symlink planted at its staging name", async () => {
  await withRig(async ({ store, dir, socket }) => {
    const content = randomBytes(CHUNK + 10)
    store.files.set("/srv/f.bin", content)
    const victim = join(dir, "victim.txt")
    await writeFile(victim, "private notes")
    await symlink(victim, join(dir, "f.bin.chariox-partial"))
    const result = await chariox(["files", "get", ...socket, "/srv/f.bin", join(dir, "f.bin")])
    assert.equal(result.exit, 0, result.stderr)
    assert.equal(await readFile(victim, "utf8"), "private notes")
    assert.deepEqual(await readFile(join(dir, "f.bin")), content)
    assert.equal(JSON.parse(result.stdout).resumed_from, 0)
    assert.deepEqual((await readdir(dir)).sort(), ["f.bin", "victim.txt"])
  })
})

test("get does not resume onto another user's file or one others can read", { skip: process.getuid?.() !== 0 }, async () => {
  for (const [uid, mode] of [[65534, 0o600], [0, 0o644]] as const) {
    await withRig(async ({ kernel, store, dir, socket }) => {
      const content = randomBytes(CHUNK + 10)
      store.files.set("/srv/f.bin", content)
      const partial = join(dir, "f.bin.chariox-partial")
      await writeFile(partial, content.subarray(0, 100))
      await chown(partial, uid, uid)
      await chmod(partial, mode)
      const result = await chariox(["files", "get", ...socket, "/srv/f.bin", join(dir, "f.bin")])
      assert.equal(result.exit, 0, result.stderr)
      assert.deepEqual(requestsOf(kernel, "ReadKernelFile").map(read => read.offset), [0, CHUNK])
      assert.equal((await stat(join(dir, "f.bin"))).uid, 0)
      assert.deepEqual(await readFile(join(dir, "f.bin")), content)
    })
  }
})

test("stat and ls print the kernel's objects and ask for the sha256 only when told to", async () => {
  await withRig(async ({ kernel, store, socket }) => {
    store.files.set("/srv/a.txt", Buffer.from("hello"))
    const plain = JSON.parse((await chariox(["files", "stat", ...socket, "/srv/a.txt"])).stdout)
    assert.deepEqual(plain, { path: "/srv/a.txt", exists: true, kind: "file", size: 5, modified_ms: 1, sha256: null, partial_size: null, partial_upload_id: null })
    const hashed = JSON.parse((await chariox(["files", "stat", ...socket, "--sha256", "/srv/a.txt"])).stdout)
    assert.equal(hashed.sha256, sha256(Buffer.from("hello")))
    assert.deepEqual(requestsOf(kernel, "StatKernelFile").map(stat => stat.with_sha256), [false, true])
    const listing = JSON.parse((await chariox(["files", "ls", ...socket, "/srv"])).stdout)
    assert.deepEqual(listing, { path: "/srv", entries: [{ name: "a.txt", kind: "file", size: 5, modified_ms: 1 }], truncated: false })
  })
})

test("a kernel error on stat arrives with its code", async () => {
  await withRig(async ({ socket }) => {
    const result = await chariox(["files", "get", ...socket, "/srv/missing", "/tmp/never-written"])
    assert.equal(JSON.parse(result.stderr).error.code, "file_not_found")
  })
})

test("--kernel goes through the gateway check and tags the requests", async () => {
  await withRig(async ({ kernel, store, socket }) => {
    store.files.set("/srv/a.txt", Buffer.from("hello"))
    const result = await chariox(["files", "stat", ...socket, "--kernel", "b3", "/srv/a.txt"])
    assert.equal(result.exit, 0, result.stderr)
    assert.deepEqual(kernel.frames.map(frame => [Object.keys(frame.request)[0], frame.kernel]), [["RelayStatus", undefined], ["StatKernelFile", "b3"]])
  })
})

test("a wrong command line is a usage error before anything connects", async () => {
  const nowhere = ["--socket", "/nonexistent/k.sock"]
  for (const argv of [
    ["files"], ["files", "bogus"], ["files", "stat", ...nowhere], ["files", "stat", ...nowhere, "a", "b"], ["files", "ls", ...nowhere, "--sha256", "/p"],
    ["files", "get", ...nowhere, "/remote"], ["files", "put", ...nowhere, "/a", "/b", "/c"], ["files", "put", ...nowhere, "--kernel"],
  ]) {
    const result = await chariox(argv)
    assert.equal(JSON.parse(result.stderr).error.code, "usage", argv.join(" "))
    assert.equal(result.exit, 2, argv.join(" "))
  }
})

test("a relative local path means the directory the agent runs in, not the CLI's own", async () => {
  await withRig(async ({ store, dir, socket }) => {
    const before = process.env.CHARIOX_CLI_ORIGINAL_CWD
    process.env.CHARIOX_CLI_ORIGINAL_CWD = dir
    try {
      const content = randomBytes(1000)
      await writeFile(join(dir, "rel.bin"), content)
      const put = await chariox(["files", "put", ...socket, "rel.bin", "/srv/rel.bin"])
      assert.equal(put.exit, 0, put.stderr)
      assert.deepEqual(store.files.get("/srv/rel.bin"), content)
      const get = await chariox(["files", "get", ...socket, "/srv/rel.bin", "back.bin"])
      assert.equal(get.exit, 0, get.stderr)
      assert.deepEqual(await readFile(join(dir, "back.bin")), content)
    } finally {
      if (before === undefined) delete process.env.CHARIOX_CLI_ORIGINAL_CWD
      else process.env.CHARIOX_CLI_ORIGINAL_CWD = before
    }
  })
})

// A kernel whose chunk replies take `delayMs(read)` to come, as a link with a round trip does.
function slowReads(delayMs: (read: { offset: number; index: number }) => number, observe: { open: number; peak: number; failAt?: number }) {
  return (serve: ReturnType<typeof serveKernelFiles>) => {
    let index = 0
    return (socket: WebSocket, frame: FakeKernelFrame) => {
      const read = frame.request.ReadKernelFile as { offset: number } | undefined
      if (!read) return serve(socket, frame)
      const mine = index++
      if (mine === observe.failAt) return void setTimeout(() => replyWith(socket, frame, { error: { code: "file_io_failed", message: "the disk went away", retryable: false } }), 5)
      observe.peak = Math.max(observe.peak, ++observe.open)
      setTimeout(() => { observe.open--; serve(socket, frame) }, delayMs({ offset: read.offset, index: mine }))
    }
  }
}

test("get keeps several chunk requests in flight and still writes the file in order", async () => {
  const observe = { open: 0, peak: 0 }
  await withRig(async ({ store, dir, socket, kernel }) => {
    const content = randomBytes(24 * CHUNK + 99)
    store.files.set("/srv/big.bin", content)
    const result = await chariox(["files", "get", ...socket, "/srv/big.bin", join(dir, "big.bin")])
    assert.equal(result.exit, 0, result.stderr)
    assert.deepEqual(await readFile(join(dir, "big.bin")), content)
    assert.ok(observe.peak >= MIN_WINDOW, `at most ${observe.peak} requests were in flight`)
    assert.deepEqual(requestsOf(kernel, "ReadKernelFile").map(read => read.offset).sort((a, b) => Number(a) - Number(b)), Array.from({ length: 25 }, (_, index) => index * CHUNK))
  }, slowReads(() => 20, observe))
})

test("get writes the right file when later chunks are answered before earlier ones", async () => {
  const observe = { open: 0, peak: 0 }
  await withRig(async ({ store, dir, socket }) => {
    const content = randomBytes(12 * CHUNK + 1)
    store.files.set("/srv/big.bin", content)
    const result = await chariox(["files", "get", ...socket, "/srv/big.bin", join(dir, "big.bin")])
    assert.equal(result.exit, 0, result.stderr)
    assert.deepEqual(await readFile(join(dir, "big.bin")), content)
    assert.deepEqual(JSON.parse(result.stdout).sha256, sha256(content))
  }, slowReads(({ index }) => 60 - 12 * (index % 5), observe))
})

test("a chunk that fails in the middle of the window keeps only a whole prefix, which the next run continues", async () => {
  const observe = { open: 0, peak: 0, failAt: 6 }
  const content = randomBytes(20 * CHUNK + 7)
  let partial: Buffer = Buffer.alloc(0)
  await withRig(async ({ store, dir, socket }) => {
    store.files.set("/srv/big.bin", content)
    const failed = await chariox(["files", "get", ...socket, "/srv/big.bin", join(dir, "big.bin")])
    assert.equal(failed.exit, 1)
    assert.equal(JSON.parse(failed.stderr).error.code, "file_io_failed")
    assert.deepEqual(await readdir(dir), ["big.bin.chariox-partial"])
    partial = await readFile(join(dir, "big.bin.chariox-partial"))
    assert.ok(partial.length <= 6 * CHUNK && partial.length % CHUNK === 0)
    assert.deepEqual(partial, content.subarray(0, partial.length))
    observe.failAt = -1
    const resumed = await chariox(["files", "get", ...socket, "/srv/big.bin", join(dir, "big.bin")])
    assert.equal(resumed.exit, 0, resumed.stderr)
    assert.equal(JSON.parse(resumed.stdout).resumed_from, partial.length)
    assert.deepEqual(await readFile(join(dir, "big.bin")), content)
    assert.deepEqual(await readdir(dir), ["big.bin"])
  }, slowReads(() => 10, observe))
})

test("a kernel that ends the file early is reported as it was before, with its offset", async () => {
  // The file shrank after the stat: reads from 3 chunks on come back empty.
  const shrinking = (serve: ReturnType<typeof serveKernelFiles>) => (socket: WebSocket, frame: FakeKernelFrame) => {
    const read = frame.request.ReadKernelFile as { path: string; offset: number } | undefined
    if (read && read.offset >= 3 * CHUNK) return replyWith(socket, frame, { response: { KernelFileChunk: { path: read.path, offset: read.offset, data_base64: "", size: 3 * CHUNK, eof: true } } })
    serve(socket, frame)
  }
  await withRig(async ({ store, dir, socket }) => {
    store.files.set("/srv/big.bin", randomBytes(8 * CHUNK))
    const result = await chariox(["files", "get", ...socket, "/srv/big.bin", join(dir, "big.bin")])
    assert.equal(result.exit, 1)
    assert.equal(JSON.parse(result.stderr).error.code, "file_io_failed")
    assert.match(JSON.parse(result.stderr).error.message, /ended at 196608 of 524288 bytes; run the same command again to continue/)
    assert.deepEqual(await readFile(join(dir, "big.bin.chariox-partial")), (store.files.get("/srv/big.bin") as Buffer).subarray(0, 3 * CHUNK))
  }, shrinking)
})

// A kernel that answers each chunk write `delayMs` after it arrives, as a link with a round trip does.
// With `holdUntil`, holds the first `holdUntil` concurrent write replies at a barrier until that many writes are in flight
// (or a fallback timeout fires), so concurrency checks stay deterministic under CPU load.
function slowWrites(delayMs: number, observe: { open: number; peak: number; failAt?: number; holdUntil?: number }) {
  return (serve: ReturnType<typeof serveKernelFiles>) => {
    let index = 0
    let barrierReleased = false
    const held: Array<() => void> = []
    let fallbackTimer: ReturnType<typeof setTimeout> | undefined
    const releaseHeld = () => {
      if (barrierReleased) return
      barrierReleased = true
      clearTimeout(fallbackTimer)
      fallbackTimer = undefined
      for (const flush of held.splice(0)) flush()
    }
    return (socket: WebSocket, frame: FakeKernelFrame) => {
      if (!frame.request.WriteKernelFile) return serve(socket, frame)
      const mine = index++
      observe.peak = Math.max(observe.peak, ++observe.open)
      const origSend = socket.send
      const rawSend = origSend.bind(socket)
      const sendReply = (text: string) => {
        observe.open--
        if (mine === observe.failAt) rawSend(JSON.stringify({ type: "response", request_id: frame.request_id, response: null, error: { code: "file_io_failed", message: "the disk went away", retryable: false } }))
        else rawSend(text)
      }
      socket.send = ((text: string) => {
        if (observe.holdUntil && !barrierReleased) {
          held.push(() => sendReply(text))
          if (observe.open >= observe.holdUntil) releaseHeld()
          else if (!fallbackTimer) fallbackTimer = setTimeout(releaseHeld, 2_000)
          return
        }
        setTimeout(() => sendReply(text), delayMs)
      }) as typeof socket.send
      try {
        serve(socket, frame)
      } finally {
        socket.send = origSend
      }
    }
  }
}

test("put keeps several chunk writes in flight and the file arrives whole", async () => {
  const observe = { open: 0, peak: 0, holdUntil: MIN_WINDOW }
  await withRig(async ({ store, dir, socket, kernel }) => {
    const content = randomBytes(24 * CHUNK + 99)
    await writeFile(join(dir, "big.bin"), content)
    const result = await chariox(["files", "put", ...socket, join(dir, "big.bin"), "/srv/big.bin"])
    assert.equal(result.exit, 0, result.stderr)
    assert.deepEqual(store.files.get("/srv/big.bin"), content)
    assert.ok(observe.peak >= MIN_WINDOW, `at most ${observe.peak} writes were in flight`)
    assert.equal(observe.open, 0, "in-flight write counter must return to 0 without stacked send wrappers")
    assert.deepEqual(requestsOf(kernel, "WriteKernelFile").map(write => write.offset), Array.from({ length: 25 }, (_, index) => index * CHUNK))
    assert.equal(JSON.parse(result.stdout).bytes_sent_or_received, content.length)
  }, slowWrites(10, observe))
})

test("put that fails in the middle of the window stops and the next run continues where the target stands", async () => {
  const observe = { open: 0, peak: 0, failAt: 6 }
  await withRig(async ({ store, dir, socket }) => {
    const content = randomBytes(20 * CHUNK + 7)
    await writeFile(join(dir, "big.bin"), content)
    const failed = await chariox(["files", "put", ...socket, join(dir, "big.bin"), "/srv/big.bin"])
    assert.equal(failed.exit, 1)
    assert.equal(JSON.parse(failed.stderr).error.code, "file_io_failed")
    assert.equal(store.files.has("/srv/big.bin"), false)
    const staged = store.partials.get("/srv/big.bin")!
    assert.ok(staged.length >= 6 * CHUNK && staged.length % CHUNK === 0)
    observe.failAt = -1
    const resumed = await chariox(["files", "put", ...socket, join(dir, "big.bin"), "/srv/big.bin"])
    assert.equal(resumed.exit, 0, resumed.stderr)
    assert.equal(JSON.parse(resumed.stdout).resumed_from, staged.length)
    assert.deepEqual(store.files.get("/srv/big.bin"), content)
  }, slowWrites(10, observe))
})

test("put of an empty file and of a file whose partial is already whole still ask the target to finish", async () => {
  await withRig(async ({ store, dir, socket, kernel }) => {
    await writeFile(join(dir, "empty"), "")
    assert.equal((await chariox(["files", "put", ...socket, join(dir, "empty"), "/srv/empty"])).exit, 0)
    assert.deepEqual(store.files.get("/srv/empty"), Buffer.alloc(0))
    const content = randomBytes(CHUNK + 3)
    await writeFile(join(dir, "whole"), content)
    store.partials.set("/srv/whole", content)
    const result = await chariox(["files", "put", ...socket, join(dir, "whole"), "/srv/whole"])
    assert.equal(result.exit, 0, result.stderr)
    assert.deepEqual(store.files.get("/srv/whole"), content)
    assert.deepEqual(requestsOf(kernel, "WriteKernelFile").map(write => [write.offset, String(write.data_base64).length]), [[0, 0], [CHUNK + 3, 0]])
  })
})

test("put starts fresh instead of failing with file_hash_mismatch when a stale partial belongs to a different upload", async () => {
  for (const overwrite of [true, false]) {
    for (const [label, size] of [["same-size", CHUNK + 17], ["larger", 2 * CHUNK + 29], ["smaller", Math.floor(CHUNK / 2)]] as const) {
      await withRig(async ({ kernel, store, dir, socket }) => {
        const stalePartial = Buffer.alloc(CHUNK + 17, 0xaa)
        const replacement = Buffer.alloc(size, 0x5b)
        const remote = `/srv/${label}-${overwrite ? "ow" : "new"}.bin`
        if (overwrite) store.files.set(remote, Buffer.from("previous-published"))
        store.partials.set(remote, stalePartial)
        const local = join(dir, `${label}.bin`)
        await writeFile(local, replacement)

        const argv = ["files", "put", ...socket, ...(overwrite ? ["--overwrite"] : []), local, remote]
        const result = await chariox(argv)
        assert.equal(result.exit, 0, `${label} (overwrite=${overwrite}): ${result.stderr}`)
        assert.deepEqual(store.files.get(remote), replacement)
        assert.equal(store.partials.has(remote), false)
        const printed = JSON.parse(result.stdout)
        assert.equal(printed.sha256, sha256(replacement))
        assert.equal(printed.resumed_from, 0)
        assert.equal(printed.bytes_sent_or_received, replacement.length)
        const writes = requestsOf(kernel, "WriteKernelFile")
        assert.equal(writes[0]!.offset, 0, `${label} (overwrite=${overwrite}) must start from offset 0`)
        assert.notEqual(writes[0]!.upload_id, "00000000-0000-0000-0000-000000000001", "stale partial identity must not be reused")
      })
    }
  }
})

test("put with --overwrite still resumes from a matching partial of the same file without re-sending its prefix", async () => {
  await withRig(async ({ kernel, store, dir, socket }) => {
    const content = randomBytes(2 * CHUNK + 19)
    await writeFile(join(dir, "same.bin"), content)
    store.files.set("/srv/same.bin", Buffer.from("old-version"))
    store.partials.set("/srv/same.bin", content.subarray(0, CHUNK + 11))

    const result = await chariox(["files", "put", ...socket, "--overwrite", join(dir, "same.bin"), "/srv/same.bin"])
    assert.equal(result.exit, 0, result.stderr)
    assert.deepEqual(store.files.get("/srv/same.bin"), content)
    assert.deepEqual(requestsOf(kernel, "WriteKernelFile").map(write => write.offset), [CHUNK + 11, 2 * CHUNK + 11])
    assert.ok(requestsOf(kernel, "WriteKernelFile").every(write => write.upload_id === "00000000-0000-0000-0000-000000000001"))
    const printed = JSON.parse(result.stdout)
    assert.equal(printed.resumed_from, CHUNK + 11)
    assert.equal(printed.bytes_sent_or_received, content.length - (CHUNK + 11))
  })
})

test("put recovers once from offset 0 if a resumed partial changes before write and fails with file_hash_mismatch", async () => {
  const content = randomBytes(2 * CHUNK + 5)
  let swapped = false
  let activeStore: FakeKernelFiles | null = null
  await withRig(async ({ kernel, store, dir, socket }) => {
    activeStore = store
    await writeFile(join(dir, "race.bin"), content)
    store.partials.set("/srv/race.bin", Buffer.from(content.subarray(0, CHUNK)))
    const result = await chariox(["files", "put", ...socket, "--overwrite", join(dir, "race.bin"), "/srv/race.bin"])
    assert.equal(result.exit, 0, result.stderr)
    assert.deepEqual(store.files.get("/srv/race.bin"), content)
    const printed = JSON.parse(result.stdout)
    assert.equal(printed.resumed_from, 0)
    assert.equal(printed.bytes_sent_or_received, content.length)
    const writes = requestsOf(kernel, "WriteKernelFile")
    assert.ok(writes.some(write => write.offset === CHUNK), "first attempt resumed after prefix matched")
    assert.ok(writes.some(write => write.offset === 0), "recovery must re-upload from offset 0")
  }, serve => (socket, frame) => {
    // Mutate the partial in-place after its prefix hash was checked, simulating a race.
    if (!swapped && "WriteKernelFile" in frame.request) {
      const req = frame.request.WriteKernelFile as { path: string; offset: number }
      if (req.offset > 0 && activeStore) {
        swapped = true
        const corrupted = Buffer.from(content.subarray(0, CHUNK))
        corrupted[0] = corrupted[0]! ^ 0xff
        activeStore.partials.set(req.path, corrupted)
      }
    }
    serve(socket, frame)
  })
})

test("put still fails with file_hash_mismatch on a fresh upload when the target reports a hash mismatch", async () => {
  const corrupting = (serve: ReturnType<typeof serveKernelFiles>) => (socket: WebSocket, frame: FakeKernelFrame) => {
    if ("WriteKernelFile" in frame.request) {
      const write = frame.request.WriteKernelFile as { data_base64: string }
      const bytes = Buffer.from(write.data_base64, "base64")
      if (bytes.length > 0) bytes[0] = bytes[0]! ^ 1
      write.data_base64 = bytes.toString("base64")
    }
    serve(socket, frame)
  }
  await withRig(async ({ kernel, store, dir, socket }) => {
    const content = randomBytes(CHUNK + 5)
    await writeFile(join(dir, "bad.bin"), content)
    const result = await chariox(["files", "put", ...socket, join(dir, "bad.bin"), "/srv/bad.bin"])
    assert.equal(result.exit, 1)
    assert.equal(JSON.parse(result.stderr).error.code, "file_hash_mismatch")
    assert.equal(store.files.has("/srv/bad.bin"), false)
    assert.equal(store.partials.has("/srv/bad.bin"), false)
    assert.deepEqual(requestsOf(kernel, "WriteKernelFile").map(w => w.offset), [0, CHUNK])
  }, corrupting)
})

test("get recovers from offset 0 when a stale local .chariox-partial belongs to a different download", async () => {
  await withRig(async ({ store, dir, socket }) => {
    const remote = randomBytes(2 * CHUNK + 13)
    store.files.set("/srv/fresh.bin", remote)
    const stale = Buffer.alloc(CHUNK + 5, 0xcc)
    await writeFile(join(dir, "fresh.bin.chariox-partial"), stale, { mode: 0o600 })
    const result = await chariox(["files", "get", ...socket, "/srv/fresh.bin", join(dir, "fresh.bin")])
    assert.equal(result.exit, 0, result.stderr)
    assert.deepEqual(await readFile(join(dir, "fresh.bin")), remote)
    assert.deepEqual(await readdir(dir), ["fresh.bin"])
    const printed = JSON.parse(result.stdout)
    assert.equal(printed.resumed_from, 0)
    assert.equal(printed.bytes_sent_or_received, remote.length)
  })
})

test("whole-file hash requests get a 300s default timeout while per-chunk requests stay at 30s and explicit --timeout wins", () => {
  const threeGib = 3 * 1024 * 1024 * 1024
  assert.equal(filesRequestTimeoutSeconds({ StatKernelFile: { path: "/big.bin", with_sha256: false } }, undefined), 30)
  assert.equal(filesRequestTimeoutSeconds({ StatKernelFile: { path: "/big.bin", with_sha256: true } }, undefined), 300)
  assert.equal(filesRequestTimeoutSeconds({ ReadKernelFile: { path: "/big.bin", offset: threeGib - CHUNK, length: CHUNK } }, undefined), 30)
  assert.equal(filesRequestTimeoutSeconds({ WriteKernelFile: { path: "/big.bin", offset: 0, total_size: threeGib } }, undefined), 30)
  assert.equal(filesRequestTimeoutSeconds({ WriteKernelFile: { path: "/big.bin", offset: threeGib - CHUNK, total_size: threeGib } }, undefined), 300)
  assert.equal(filesRequestTimeoutSeconds({ WriteKernelFile: { path: "/big.bin", offset: threeGib, total_size: threeGib } }, undefined), 300)
  assert.equal(filesRequestTimeoutSeconds({ StatKernelFile: { path: "/big.bin", with_sha256: true } }, 12), 12)
  assert.equal(filesRequestTimeoutSeconds({ WriteKernelFile: { path: "/big.bin", offset: threeGib - 1, total_size: threeGib } }, 12), 12)
})

test("put and get resume and verify a 3 GiB sparse file past the old 2 GiB cap", async () => {
  const threeGib = 3 * 1024 * 1024 * 1024
  const tail = Buffer.from("row357-3gib-tail")
  const prefixLen = threeGib - tail.length
  const dir = await mkdtemp(join(tmpdir(), "chx-files-3gib-"))
  const localSrc = join(dir, "src.bin")
  const localDst = join(dir, "dst.bin")
  try {
    const src = await open(localSrc, "w")
    try {
      await src.truncate(threeGib)
      await src.write(tail, 0, tail.length, prefixLen)
    } finally { await src.close() }

    // Precompute prefix + full hashes of the 3 GiB sparse file (fast in OpenSSL).
    const prefixHash = createHash("sha256")
    const fullHash = createHash("sha256")
    const zeros = Buffer.alloc(1024 * 1024)
    let rem = prefixLen
    while (rem > 0) {
      const slice = rem >= zeros.length ? zeros : zeros.subarray(0, rem)
      prefixHash.update(slice)
      fullHash.update(slice)
      rem -= slice.length
    }
    fullHash.update(tail)
    const expectedPrefixSha = prefixHash.digest("hex")
    const expectedFullSha = fullHash.digest("hex")

    const partialId = "00000000-0000-0000-0000-000000000357"
    let uploadedTail: Buffer | null = null
    const kernel = await startFakeKernel((socket, frame) => {
      const [name, body] = Object.entries(frame.request)[0] as [string, any]
      if (name === "StatKernelFile") {
        if (body.path === "/srv/big.bin.chariox-partial") {
          return replyWith(socket, frame, {
            response: { KernelFileStat: { stat: { path: body.path, exists: true, kind: "file", size: prefixLen, modified_ms: 1, sha256: body.with_sha256 ? expectedPrefixSha : null, partial_size: null, partial_upload_id: null } } },
          })
        }
        const exists = uploadedTail !== null
        return replyWith(socket, frame, {
          response: { KernelFileStat: { stat: { path: body.path, exists, kind: exists ? "file" : null, size: exists ? threeGib : null, modified_ms: exists ? 1 : null, sha256: exists && body.with_sha256 ? expectedFullSha : null, partial_size: exists ? null : prefixLen, partial_upload_id: exists ? null : partialId } } },
        })
      }
      if (name === "WriteKernelFile") {
        assert.equal(body.offset, prefixLen)
        assert.equal(body.total_size, threeGib)
        assert.equal(body.upload_id, partialId)
        assert.equal(body.sha256, expectedFullSha)
        uploadedTail = Buffer.from(body.data_base64, "base64")
        return replyWith(socket, frame, {
          response: { KernelFileWritten: { path: body.path, received: threeGib, complete: true, sha256: expectedFullSha } },
        })
      }
      if (name === "ReadKernelFile") {
        assert.equal(body.offset, prefixLen)
        assert.equal(body.length, tail.length)
        return replyWith(socket, frame, {
          response: { KernelFileChunk: { path: body.path, offset: prefixLen, data_base64: uploadedTail!.toString("base64"), size: threeGib, eof: true } },
        })
      }
      replyWith(socket, frame, { error: { code: "unexpected", message: name, retryable: false } })
    })
    try {
      const put = await chariox(["files", "put", "--socket", kernel.path, localSrc, "/srv/big.bin"])
      assert.equal(put.exit, 0, put.stderr)
      assert.deepEqual(uploadedTail, tail)
      const putOut = JSON.parse(put.stdout)
      assert.deepEqual([putOut.size, putOut.resumed_from, putOut.bytes_sent_or_received, putOut.sha256], [threeGib, prefixLen, tail.length, expectedFullSha])

      // Pre-seed a sparse local partial for get so we exercise > 2 GiB resume + hashOf.
      const partial = await open(`${localDst}.chariox-partial`, "w", 0o600)
      try { await partial.truncate(prefixLen) } finally { await partial.close() }
      const get = await chariox(["files", "get", "--socket", kernel.path, "/srv/big.bin", localDst])
      assert.equal(get.exit, 0, get.stderr)
      const getOut = JSON.parse(get.stdout)
      assert.deepEqual([getOut.size, getOut.resumed_from, getOut.bytes_sent_or_received, getOut.sha256], [threeGib, prefixLen, tail.length, expectedFullSha])
      assert.equal((await stat(localDst)).size, threeGib)
    } finally { await kernel.close() }
  } finally { await rm(dir, { recursive: true, force: true }) }
})

test("files sync-* verbs send CreateFolderSync, ListFolderSyncs, GetFolderSyncStatus, SetFolderSyncPaused and RemoveFolderSync", async () => {
  const sampleSync = (paused: boolean) => ({
    sync_id: "fsync-cli-1",
    name: "Notes",
    path: "/home/alice/Notes",
    state: paused ? "paused" : "synced",
    paused,
    machine_count: 2,
    peers: [{ machine: "MacBook Pro", path: "/Users/alice/Notes", state: paused ? "paused" : "synced", last_synced_ms: 1_797_300_000_000, error: null }],
    conflicts: [],
    pending_files: 0,
    last_synced_ms: 1_797_300_000_000,
  })
  const handleSync = (serve: ReturnType<typeof serveKernelFiles>) => (socket: WebSocket, frame: FakeKernelFrame) => {
    if ("CreateFolderSync" in frame.request) return replyWith(socket, frame, { response: { FolderSync: { sync: sampleSync(false) } } })
    if ("ListFolderSyncs" in frame.request) return replyWith(socket, frame, { response: { FolderSyncs: { syncs: [sampleSync(false)] } } })
    if ("GetFolderSyncStatus" in frame.request) return replyWith(socket, frame, { response: { FolderSync: { sync: sampleSync(false) } } })
    if ("SetFolderSyncPaused" in frame.request) {
      const paused = Boolean((frame.request.SetFolderSyncPaused as { paused?: boolean }).paused)
      return replyWith(socket, frame, { response: { FolderSync: { sync: sampleSync(paused) } } })
    }
    if ("RemoveFolderSync" in frame.request) {
      const sync_id = String((frame.request.RemoveFolderSync as { sync_id?: string }).sync_id ?? "")
      return replyWith(socket, frame, { response: { FolderSyncRemoved: { sync_id } } })
    }
    serve(socket, frame)
  }
  await withRig(async ({ kernel, socket }) => {
    const created = await chariox([
      "files", "sync-create", ...socket,
      "/home/alice/Notes",
      "--name", "Notes",
      "--peer", "MacBook Pro:/Users/alice/Notes",
    ])
    assert.equal(created.exit, 0, created.stderr)
    assert.equal(JSON.parse(created.stdout).sync.sync_id, "fsync-cli-1")
    assert.deepEqual(requestsOf(kernel, "CreateFolderSync"), [{
      name: "Notes",
      path: "/home/alice/Notes",
      machines: [{ machine: "MacBook Pro", path: "/Users/alice/Notes" }],
    }])

    const listed = await chariox(["files", "sync-list", ...socket])
    assert.equal(listed.exit, 0, listed.stderr)
    assert.equal(JSON.parse(listed.stdout).syncs[0].peers[0].machine, "MacBook Pro")

    const status = await chariox(["files", "sync-status", ...socket, "fsync-cli-1"])
    assert.equal(status.exit, 0, status.stderr)
    assert.equal(JSON.parse(status.stdout).sync.state, "synced")

    const paused = await chariox(["files", "sync-pause", ...socket, "fsync-cli-1"])
    assert.equal(paused.exit, 0, paused.stderr)
    assert.equal(JSON.parse(paused.stdout).sync.paused, true)

    const resumed = await chariox(["files", "sync-resume", ...socket, "fsync-cli-1"])
    assert.equal(resumed.exit, 0, resumed.stderr)
    assert.equal(JSON.parse(resumed.stdout).sync.paused, false)
    assert.deepEqual(requestsOf(kernel, "SetFolderSyncPaused"), [
      { sync_id: "fsync-cli-1", paused: true },
      { sync_id: "fsync-cli-1", paused: false },
    ])

    const removed = await chariox(["files", "sync-remove", ...socket, "fsync-cli-1"])
    assert.equal(removed.exit, 0, removed.stderr)
    assert.equal(JSON.parse(removed.stdout).sync_id, "fsync-cli-1")
  }, handleSync)
})

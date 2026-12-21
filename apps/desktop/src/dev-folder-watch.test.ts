// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { execFile } from "node:child_process"
import { chmod, mkdir, mkdtemp, readFile, rename, rm, stat, symlink, writeFile } from "node:fs/promises"
import { createServer as createHttpServer, request as httpRequest } from "node:http"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import test from "node:test"
import { fileURLToPath, pathToFileURL } from "node:url"
import { promisify } from "node:util"

import { findChromiumExecutable } from "./chromium-launcher.js"
import { parseDesktopCliArgs, runDesktopCli } from "./cli.js"
import { DESKTOP_CONTROL_FILE, forwardOpenWithToRunningDesktop, readLiveControlRecord, readOpenWithFiles, startDesktopHost } from "./desktop-host.js"

const execFileAsync = promisify(execFile)
import {
  buildLinuxDesktopEntry,
  buildMacOsInfoPlist,
  DESKTOP_FILE_ASSOCIATIONS_FILE,
} from "./file-associations.js"
import { encodeCanonicalUstar, isIgnoredDevPath, MAX_DEV_PACK_BYTES, packDevFolder, parseCanonicalUstar, readSignedCxappPackage, watchDevFolder, type DevPackBundle } from "./dev-folder-watch.js"
import { DESKTOP_CONTROL_OPEN_WITH_PATH, DESKTOP_LAUNCH_PATH, startDesktopLoopbackServer } from "./loopback-server.js"

const builtWebDist = resolve(fileURLToPath(new URL("../../ui/dist", import.meta.url)))

test("isIgnoredDevPath filters target, node_modules, dotfiles, and editor swap files", () => {
  for (const ignored of ["target/debug/app.wasm", "bundle/node_modules/x/index.js", ".git/HEAD", ".DS_Store", "bundle/.env", "bundle/ui/index.html.swp", "app.json~"]) {
    assert.equal(isIgnoredDevPath(ignored), true, `Must ignore ${ignored}`)
  }
  for (const included of ["app.json", "bundle/ui/index.html", "bundle/runtime/app.wasm"]) {
    assert.equal(isIgnoredDevPath(included), false, `Must include ${included}`)
  }
})

test("packDevFolder deterministically packs app.json + bundle/ and rejects missing files or escaping symlinks", async t => {
  const root = await mkdtemp(join(tmpdir(), "desktop-dev-pack-"))
  const outside = await mkdtemp(join(tmpdir(), "desktop-dev-outside-"))
  t.after(async () => {
    await rm(root, { recursive: true, force: true })
    await rm(outside, { recursive: true, force: true })
  })

  await assert.rejects(() => packDevFolder(join(root, "does-not-exist")), { code: "source_unavailable" })

  await writeFile(join(root, "app.json"), JSON.stringify({ version: "0.1.0", appId: "com.chariox.demo" }))
  await assert.rejects(() => packDevFolder(root), { code: "source_unavailable" }, "missing bundle/ fails closed")

  await mkdir(join(root, "bundle", "ui"), { recursive: true })
  await mkdir(join(root, "bundle", "target"), { recursive: true })
  await writeFile(join(root, "bundle", "ui", "index.html"), "<!doctype html><div>v1</div>")
  await writeFile(join(root, "bundle", "target", "ignored.bin"), "ignored")
  await writeFile(join(root, "bundle", ".hidden"), "ignored")

  const first = await packDevFolder(root)
  const second = await packDevFolder(root)
  assert.equal(first.appId, "com.chariox.demo")
  assert.equal(first.digest, second.digest, "pack digest is deterministic")
  assert.equal(first.signed, false)
  // Payload paths are strictly relative to bundle/ (never prefixed with bundle/ or app.json).
  assert.deepEqual(first.files.map(f => f.path), ["ui/index.html"])
  const tarBytes = Buffer.from(first.packageBase64, "base64")
  assert.equal(tarBytes.length % 512, 0, "packed archive must be 512-byte aligned USTAR")
  assert.equal(tarBytes.subarray(257, 263).toString("ascii"), "ustar\0", "USTAR magic present in header")
  assert.ok(tarBytes.subarray(tarBytes.length - 1024).every(b => b === 0), "two 512-byte zero EOF blocks")

  // Verify exact OSS dev_bundle.rs entry order and contents:
  // 1. manifest.json (canonical sorted keys), 2. empty integrity.json, 3. empty signatures/publisher.sig, 4..N payload relative to bundle/.
  const parsed = parseCanonicalUstar(tarBytes)
  assert.deepEqual(parsed.map(e => e.path), ["manifest.json", "integrity.json", "signatures/publisher.sig", "ui/index.html"])
  assert.equal(parsed[0]!.bytes.toString("utf8"), '{"appId":"com.chariox.demo","version":"0.1.0"}', "manifest.json must be canonical sorted-key JSON")
  assert.equal(parsed[1]!.bytes.length, 0, "integrity.json must be empty in unsigned dev transport")
  assert.equal(parsed[2]!.bytes.length, 0, "signatures/publisher.sig must be empty in unsigned dev transport")
  assert.equal(parsed[3]!.bytes.toString("utf8"), "<!doctype html><div>v1</div>")

  // readSignedCxappPackage explicitly refuses unsigned folders and unsigned bundles with chariox-app-package pack guidance,
  // and accepts a real signed .cxapp archive (non-empty integrity.json & signatures/publisher.sig).
  await assert.rejects(() => readSignedCxappPackage(root), /chariox-app-package pack/)
  const unsignedCxapp = join(root, "unsigned.cxapp")
  await writeFile(unsignedCxapp, tarBytes)
  await assert.rejects(() => readSignedCxappPackage(unsignedCxapp), /chariox-app-package pack/)
  const signedArchive = encodeCanonicalUstar([
    { path: "manifest.json", bytes: Buffer.from('{"appId":"com.chariox.demo","version":"1.0.0"}') },
    { path: "integrity.json", bytes: Buffer.from('{"schema":"chariox.integrity.v2","files":[]}') },
    { path: "signatures/publisher.sig", bytes: Buffer.from('{"algorithm":"ed25519","value":"sig"}') },
    { path: "ui/index.html", bytes: Buffer.from("<!doctype html><div>signed</div>") },
  ])
  const signedCxappPath = join(root, "release.cxapp")
  await writeFile(signedCxappPath, signedArchive)
  const readSigned = await readSignedCxappPackage(signedCxappPath)
  assert.equal(readSigned.signed, true)
  assert.equal(readSigned.appId, "com.chariox.demo")

  // Symlinked .cxapp path is refused by anchored O_NOFOLLOW check.
  const linkedCxapp = join(root, "linked.cxapp")
  await symlink(signedCxappPath, linkedCxapp)
  await assert.rejects(() => readSignedCxappPackage(linkedCxapp), { code: "invalid_package" })

  // Symlink escaping the App folder is refused fail-closed.
  await writeFile(join(outside, "secret.txt"), "outside")
  await symlink(join(outside, "secret.txt"), join(root, "bundle", "escape.txt"))
  await assert.rejects(() => packDevFolder(root), { code: "invalid_dev_folder" })
})

test("packDevFolder rejects top-level symlinked app.json and bundle/ roots escaping the folder", async t => {
  const outside = await mkdtemp(join(tmpdir(), "desktop-dev-top-outside-"))
  const linkedManifestRoot = await mkdtemp(join(tmpdir(), "desktop-dev-linked-manifest-"))
  const linkedBundleRoot = await mkdtemp(join(tmpdir(), "desktop-dev-linked-bundle-"))
  t.after(async () => {
    await rm(outside, { recursive: true, force: true })
    await rm(linkedManifestRoot, { recursive: true, force: true })
    await rm(linkedBundleRoot, { recursive: true, force: true })
  })

  await writeFile(join(outside, "app.json"), JSON.stringify({ appId: "com.chariox.escape" }))
  await mkdir(join(outside, "bundle"), { recursive: true })
  await writeFile(join(outside, "bundle", "index.html"), "escaped")

  // 1) Top-level app.json symlink pointing outside root is refused.
  await symlink(join(outside, "app.json"), join(linkedManifestRoot, "app.json"))
  await mkdir(join(linkedManifestRoot, "bundle"), { recursive: true })
  await assert.rejects(() => packDevFolder(linkedManifestRoot), { code: "invalid_dev_folder" })

  // 2) Top-level bundle/ symlink pointing outside root is refused.
  await writeFile(join(linkedBundleRoot, "app.json"), JSON.stringify({ appId: "com.chariox.escape" }))
  await symlink(join(outside, "bundle"), join(linkedBundleRoot, "bundle"))
  await assert.rejects(() => packDevFolder(linkedBundleRoot), { code: "invalid_dev_folder" })
})

test("Desktop loopback server exposes authenticated dev-folder pack/watch endpoints and injects __charioxDesktopDevFolder", async t => {
  const folder = await mkdtemp(join(tmpdir(), "desktop-dev-bridge-"))
  t.after(async () => { await rm(folder, { recursive: true, force: true }) })
  await mkdir(join(folder, "bundle"), { recursive: true })
  await writeFile(join(folder, "app.json"), JSON.stringify({ appId: "com.chariox.bridge" }))
  await writeFile(join(folder, "bundle", "index.html"), "<h1>bridge</h1>")

  const server = await startDesktopLoopbackServer({ webDistRoot: builtWebDist, launchNonce: "dev-nonce-1" })
  t.after(async () => { await server.close() })

  const httpCall = (method: string, path: string, headers: Record<string, string>, body?: string) =>
    new Promise<{ status: number; headers: Record<string, string | string[] | undefined>; body: string }>((resolveReq, rejectReq) => {
      const req = httpRequest({ host: "127.0.0.1", port: server.port, path, method, headers }, res => {
        const chunks: Buffer[] = []
        res.on("data", chunk => chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)))
        res.on("end", () => resolveReq({ status: res.statusCode ?? 0, headers: res.headers, body: Buffer.concat(chunks).toString("utf8") }))
      })
      req.once("error", rejectReq)
      if (body) req.write(body)
      req.end()
    })

  // Unauthenticated pack request fails closed with 403.
  const unauthPack = await httpCall("POST", `${server.terminalPath}/dev-folder/pack`, { Host: server.host, Origin: server.origin }, JSON.stringify({ directory: folder }))
  assert.equal(unauthPack.status, 403)

  // Exchange launch nonce via POST body for path-scoped session cookie.
  const launch = await httpCall(
    "POST",
    DESKTOP_LAUNCH_PATH,
    { Host: server.host, Origin: "null", "Content-Type": "application/x-www-form-urlencoded" },
    "nonce=dev-nonce-1",
  )
  assert.equal(launch.status, 200)
  const setCookie = Array.isArray(launch.headers["set-cookie"]) ? launch.headers["set-cookie"][0]! : String(launch.headers["set-cookie"])
  const sessionCookie = setCookie.split(";")[0]!

  // Attested Desktop document injects __charioxDesktopDevFolder and __charioxDesktopOpenWith.
  const doc = await httpCall("GET", server.terminalPath, { Host: server.host, Cookie: sessionCookie })
  assert.equal(doc.status, 200)
  assert.match(doc.body, /__charioxDesktopDevFolder/)
  assert.match(doc.body, /__charioxDesktopOpenWith/)

  // Open-With endpoint fails closed without session cookie, delivers queued payload once, and deletes on consume ack.
  const unauthOpenWith = await httpCall("GET", `${server.terminalPath}/open-with`, { Host: server.host })
  assert.equal(unauthOpenWith.status, 403)
  const deliveryId = server.dispatchOpenWith({
    installationId: "inst-docs",
    targetWindowId: "win-1",
    files: [{ name: "notes.md", bodyBase64: Buffer.from("# hi").toString("base64"), mimeType: "text/markdown" }],
  })
  assert.ok(deliveryId)
  const ackFirst = await httpCall("DELETE", `${server.terminalPath}/open-with?id=${encodeURIComponent(deliveryId)}`, { Host: server.host, Origin: server.origin, Cookie: sessionCookie })
  assert.equal(ackFirst.status, 200)
  assert.deepEqual(JSON.parse(ackFirst.body), { consumed: true })
  const ackSecond = await httpCall("DELETE", `${server.terminalPath}/open-with?id=${encodeURIComponent(deliveryId)}`, { Host: server.host, Origin: server.origin, Cookie: sessionCookie })
  assert.equal(ackSecond.status, 200)
  assert.deepEqual(JSON.parse(ackSecond.body), { consumed: false }, "open-with delivery is consumed once")

  // Foreign Origin fails closed with 403 even with valid cookie.
  const foreignPack = await httpCall("POST", `${server.terminalPath}/dev-folder/pack`, { Host: server.host, Origin: "https://evil.test", Cookie: sessionCookie }, JSON.stringify({ directory: folder }))
  assert.equal(foreignPack.status, 403)

  // Authenticated same-origin pack succeeds and returns canonical USTAR packageBase64.
  const okPack = await httpCall("POST", `${server.terminalPath}/dev-folder/pack`, { Host: server.host, Origin: server.origin, Cookie: sessionCookie, "Content-Type": "application/json" }, JSON.stringify({ directory: folder }))
  assert.equal(okPack.status, 200)
  const packed = JSON.parse(okPack.body) as DevPackBundle
  assert.equal(packed.appId, "com.chariox.bridge")
  const tarBuf = Buffer.from(packed.packageBase64, "base64")
  assert.equal(tarBuf.subarray(257, 263).toString("ascii"), "ustar\0")
  // Rust tar 0.4.46 canonical checksum: 7 zero-padded octal digits + NUL (never 6 digits + NUL + space).
  const cksumField = tarBuf.subarray(148, 156)
  assert.match(cksumField.toString("ascii"), /^[0-7]{7}\0$/)

  // Missing or non-directory watch targets fail synchronously with 400 before registering a watchId.
  const badWatch = await httpCall(
    "POST",
    `${server.terminalPath}/dev-folder/watch`,
    { Host: server.host, Origin: server.origin, Cookie: sessionCookie, "Content-Type": "application/json" },
    JSON.stringify({ directory: join(folder, "does-not-exist") }),
  )
  assert.equal(badWatch.status, 400, "nonexistent watch folder must fail loudly before returning watchId")
  assert.match(JSON.parse(badWatch.body).error ?? "", /does not exist/i)

  const fileWatch = await httpCall(
    "POST",
    `${server.terminalPath}/dev-folder/watch`,
    { Host: server.host, Origin: server.origin, Cookie: sessionCookie, "Content-Type": "application/json" },
    JSON.stringify({ directory: join(folder, "app.json") }),
  )
  assert.equal(fileWatch.status, 400, "watching a regular file instead of a folder must fail with 400")

  // Watch start -> recoverable pack error emits SSE `pack-error` while keeping watch active -> valid save emits `push` -> DELETE stops watch.
  const watchStart = await httpCall("POST", `${server.terminalPath}/dev-folder/watch`, { Host: server.host, Origin: server.origin, Cookie: sessionCookie, "Content-Type": "application/json" }, JSON.stringify({ directory: folder }))
  assert.equal(watchStart.status, 200)
  const { watchId } = JSON.parse(watchStart.body) as { watchId: string }
  assert.ok(watchId)

  const sseEvents: string[] = []
  const sseReq = httpRequest({
    host: "127.0.0.1",
    port: server.port,
    path: `${server.terminalPath}/dev-folder/watch?id=${encodeURIComponent(watchId)}`,
    method: "GET",
    headers: { Host: server.host, Cookie: sessionCookie },
  })
  t.after(() => { sseReq.destroy() })
  const sseConnected = new Promise<void>(resolveConnected => {
    sseReq.on("response", res => {
      res.setEncoding("utf8")
      res.on("data", chunk => {
        sseEvents.push(String(chunk))
        if (sseEvents.join("").includes(": connected")) resolveConnected()
      })
    })
  })
  sseReq.end()
  await sseConnected
  // Give macOS FSEvents a brief settle beat after attaching to a fresh temp folder.
  await new Promise(r => setTimeout(r, 150))

  // Corrupt app.json to trigger a recoverable pack error over SSE without closing the watch stream.
  // Space retries well beyond the 120ms debounce window so macOS FSEvents never resets the debounce timer.
  const deadlineErr = Date.now() + 6000
  for (let attempt = 0; Date.now() < deadlineErr && !sseEvents.join("").includes("event: pack-error"); attempt++) {
    if (attempt % 25 === 0) {
      await writeFile(join(folder, "app.json"), `{broken json ${attempt}`)
      await writeFile(join(folder, "bundle", `err-${attempt}.txt`), "x")
    }
    await new Promise(r => setTimeout(r, 30))
  }
  assert.match(sseEvents.join(""), /event: pack-error/, "recoverable pack error must stream over SSE")

  // Restore valid app.json -> watch stays active and streams a fresh `event: push` on the SAME SSE connection!
  const deadlinePush = Date.now() + 6000
  for (let attempt = 0; Date.now() < deadlinePush && !sseEvents.join("").includes("event: push"); attempt++) {
    if (attempt % 25 === 0) {
      await writeFile(join(folder, "app.json"), JSON.stringify({ appId: "com.chariox.bridge", rev: attempt }))
      await writeFile(join(folder, "bundle", `ok-${attempt}.txt`), "ok")
    }
    await new Promise(r => setTimeout(r, 30))
  }
  assert.match(sseEvents.join(""), /event: push/, "watch must remain active after recoverable pack error and stream subsequent push")

  sseReq.destroy()
  const watchStop = await httpCall("DELETE", `${server.terminalPath}/dev-folder/watch?id=${encodeURIComponent(watchId)}`, { Host: server.host, Origin: server.origin, Cookie: sessionCookie })
  assert.equal(watchStop.status, 200)
})

test("watchDevFolder keeps strictly one push in flight and pushes the newest revision after a concurrent save", async t => {
  const root = await mkdtemp(join(tmpdir(), "desktop-dev-watch-"))
  t.after(async () => { await rm(root, { recursive: true, force: true }) })
  await mkdir(join(root, "bundle", "ui"), { recursive: true })
  await writeFile(join(root, "app.json"), JSON.stringify({ appId: "com.chariox.watch" }))
  await writeFile(join(root, "bundle", "ui", "index.html"), "v1")

  let activePushes = 0
  let maxConcurrent = 0
  const pushedContents: string[] = []
  let releaseFirst!: () => void
  const firstGate = new Promise<void>(resolve => { releaseFirst = resolve })

  const watcher = watchDevFolder({
    directory: root,
    debounceMs: 20,
    onPush: async (bundle: DevPackBundle) => {
      activePushes++
      maxConcurrent = Math.max(maxConcurrent, activePushes)
      const html = Buffer.from(bundle.files.find(f => f.path === "ui/index.html")!.bodyBase64, "base64").toString("utf8")
      pushedContents.push(html)
      if (pushedContents.length === 1) await firstGate
      activePushes--
    },
  })
  t.after(() => watcher.close())

  // Start push #1 (paused at gate), then save v2 and v3 while #1 is still in flight.
  const firstPush = watcher.trigger()
  for (let i = 0; i < 50 && pushedContents.length === 0; i++) await new Promise(r => setTimeout(r, 10))
  assert.deepEqual(pushedContents, ["v1"])

  await writeFile(join(root, "bundle", "ui", "index.html"), "v2")
  const concurrentTrigger = watcher.trigger()
  await writeFile(join(root, "bundle", "ui", "index.html"), "v3")
  releaseFirst()
  await Promise.all([firstPush, concurrentTrigger])

  assert.equal(maxConcurrent, 1, "at most one push may be in flight at any time")
  assert.deepEqual(pushedContents, ["v1", "v3"], "trailing push captures the newest saved revision")
})

test("packDevFolder enforces the 16 MiB cap on both app.json manifest and bundle files via bounded reads", async t => {
  const manifestRoot = await mkdtemp(join(tmpdir(), "desktop-dev-big-manifest-"))
  t.after(async () => { await rm(manifestRoot, { recursive: true, force: true }) })
  await mkdir(join(manifestRoot, "bundle"), { recursive: true })
  // Oversized app.json exceeding MAX_DEV_PACK_BYTES.
  await writeFile(join(manifestRoot, "app.json"), Buffer.alloc(MAX_DEV_PACK_BYTES + 1024, 0x20))
  await assert.rejects(() => packDevFolder(manifestRoot), { code: "invalid_dev_folder" })

  const bundleRoot = await mkdtemp(join(tmpdir(), "desktop-dev-big-bundle-"))
  t.after(async () => { await rm(bundleRoot, { recursive: true, force: true }) })
  await mkdir(join(bundleRoot, "bundle"), { recursive: true })
  const manifest = JSON.stringify({ appId: "com.chariox.big" })
  await writeFile(join(bundleRoot, "app.json"), manifest)
  // Combined manifest + bundle file exceeds MAX_DEV_PACK_BYTES by 64 bytes.
  await writeFile(join(bundleRoot, "bundle", "payload.bin"), Buffer.alloc(MAX_DEV_PACK_BYTES - Buffer.byteLength(manifest) + 64, 0x41))
  await assert.rejects(() => packDevFolder(bundleRoot), { code: "invalid_dev_folder" })
})

test("encodeCanonicalUstar matches Rust tar 0.4.46 checksum format and strict UTF-8 code-point sort order, and rejects nested ancestor symlink escapes", async t => {
  const root = await mkdtemp(join(tmpdir(), "desktop-dev-ustar-"))
  const outside = await mkdtemp(join(tmpdir(), "desktop-dev-outside-"))
  t.after(async () => {
    await rm(root, { recursive: true, force: true })
    await rm(outside, { recursive: true, force: true })
  })

  await mkdir(join(root, "bundle", "ui"), { recursive: true })
  await writeFile(join(root, "app.json"), JSON.stringify({ appId: "com.chariox.sort" }))
  // Mixed-case & underscore names (distinct for case-insensitive APFS) where localeCompare puts a.js before B.js,
  // whereas Rust UTF-8 code-point order strictly orders B.js < Z.js < _init.js < a.js.
  await writeFile(join(root, "bundle", "ui", "a.js"), "lower-a")
  await writeFile(join(root, "bundle", "ui", "Z.js"), "upper-z")
  await writeFile(join(root, "bundle", "ui", "B.js"), "upper-b")
  await writeFile(join(root, "bundle", "ui", "_init.js"), "underscore")

  const packed = await packDevFolder(root)
  const tarBuf = Buffer.from(packed.packageBase64, "base64")
  const entries = parseCanonicalUstar(tarBuf)
  assert.deepEqual(
    entries.map(e => e.path),
    ["manifest.json", "integrity.json", "signatures/publisher.sig", "ui/B.js", "ui/Z.js", "ui/_init.js", "ui/a.js"],
    "entries must follow strict control order then UTF-8 lexical code-point order",
  )

  // Verify EVERY header block's checksum matches Rust tar 0.4.46 (7 zero-padded octal digits + NUL).
  let offset = 0
  for (const entry of entries) {
    const header = Buffer.from(tarBuf.subarray(offset, offset + 512))
    const rawCksum = header.subarray(148, 156).toString("ascii")
    assert.match(rawCksum, /^[0-7]{7}\0$/, `header checksum for ${entry.path} must be 7 octal digits + NUL`)
    const parsedCksum = Number.parseInt(rawCksum.slice(0, 7), 8)
    header.fill(0x20, 148, 156)
    let expectedSum = 0
    for (let i = 0; i < 512; i++) expectedSum += header[i]!
    assert.equal(parsedCksum, expectedSum, `exact byte-sum checksum for ${entry.path}`)
    offset += 512 + Math.ceil(entry.bytes.length / 512) * 512
  }

  // Nested ancestor directory symlink pointing outside the chosen folder is rejected by step-by-step containment.
  await writeFile(join(outside, "secret.txt"), "outside-secret")
  await symlink(outside, join(root, "bundle", "ui", "escaped"))
  await assert.rejects(() => packDevFolder(root), { code: "invalid_dev_folder" })
})

test("packDevFolder binds reads to verified dir_fds so concurrent ancestor directory replacement cannot redirect reads outside the folder", async t => {
  const root1 = await mkdtemp(join(tmpdir(), "desktop-dev-race-after-"))
  const root2 = await mkdtemp(join(tmpdir(), "desktop-dev-race-before-"))
  const outside = await mkdtemp(join(tmpdir(), "desktop-dev-race-outside-"))
  t.after(async () => {
    await rm(root1, { recursive: true, force: true })
    await rm(root2, { recursive: true, force: true })
    await rm(outside, { recursive: true, force: true })
  })

  await writeFile(join(outside, "index.html"), "OUTSIDE-SECRET-DATA")

  // Case 1: Attacker swaps `bundle/ui` for a symlink to `outside` AFTER `bundle/ui` dir_fd is opened
  // and BEFORE `index.html` is read. Because the leaf read is bound via `openat(ui_dir_fd, "index.html")`,
  // it MUST stay bound to the verified directory inode and never read OUTSIDE-SECRET-DATA.
  await mkdir(join(root1, "bundle", "ui"), { recursive: true })
  await writeFile(join(root1, "app.json"), JSON.stringify({ appId: "com.chariox.race1" }))
  await writeFile(join(root1, "bundle", "ui", "index.html"), "verified-inside-content")

  let swappedAfterOpen = false
  const packed = await packDevFolder(root1, {
    onDirectoryOpened: async relDir => {
      if (relDir === "bundle/ui" && !swappedAfterOpen) {
        swappedAfterOpen = true
        await rename(join(root1, "bundle", "ui"), join(root1, "bundle", ".ui-moved"))
        await symlink(outside, join(root1, "bundle", "ui"))
      }
    },
  })
  assert.equal(swappedAfterOpen, true)
  const html = Buffer.from(packed.files.find(f => f.path === "ui/index.html")!.bodyBase64, "base64").toString("utf8")
  assert.equal(html, "verified-inside-content", "openat(dir_fd) must read the original verified inode, never the swapped outside symlink")
  assert.doesNotMatch(html, /OUTSIDE-SECRET-DATA/)

  // Case 2: Attacker swaps `bundle/ui` for a symlink to `outside` AFTER `bundle` is opened and BEFORE `bundle/ui` is opened.
  // `openat(bundle_fd, "ui", O_DIRECTORY | O_NOFOLLOW)` MUST fail closed with `invalid_dev_folder` and read zero outside bytes.
  await mkdir(join(root2, "bundle", "ui"), { recursive: true })
  await writeFile(join(root2, "app.json"), JSON.stringify({ appId: "com.chariox.race2" }))
  await writeFile(join(root2, "bundle", "ui", "index.html"), "verified-inside-2")

  let swappedBeforeChildOpen = false
  await assert.rejects(
    () => packDevFolder(root2, {
      onDirectoryOpened: async relDir => {
        if (relDir === "bundle" && !swappedBeforeChildOpen) {
          swappedBeforeChildOpen = true
          await rename(join(root2, "bundle", "ui"), join(root2, "bundle", ".ui-moved"))
          await symlink(outside, join(root2, "bundle", "ui"))
        }
      },
    }),
    { code: "invalid_dev_folder" },
  )
  assert.equal(swappedBeforeChildOpen, true)
})

test("Desktop CLI parses repeatable --open-with + --open-with-app and loopback server delivers & consumes real SSE open-with events", async t => {
  const dir = await mkdtemp(join(tmpdir(), "desktop-open-with-sse-"))
  t.after(async () => { await rm(dir, { recursive: true, force: true }) })
  const fileA = join(dir, "draft.md")
  const fileB = join(dir, "sheet.csv")
  await writeFile(fileA, "# Hello Open With")
  await writeFile(fileB, "a,b\n1,2\n")

  // 1) CLI arg parsing for repeatable --open-with + --open-with-app (+ fails closed without --open-with-app).
  assert.throws(() => parseDesktopCliArgs(["--open-with", fileA]), /--open-with-app/)
  const parsed = parseDesktopCliArgs(["--headless", "--open-with", fileA, `--open-with=${fileB}`, "--open-with-app", "inst-docs", "--open-with-window=win-2"])
  assert.equal(parsed.headless, true)
  assert.deepEqual(parsed.openWith, {
    installationId: "inst-docs",
    filePaths: [resolve(fileA), resolve(fileB)],
    targetWindowId: "win-2",
  })

  // 2) Start loopback server, exchange launch nonce via POST for cookie, dispatch Open With, read real SSE event, then DELETE ack.
  const server = await startDesktopLoopbackServer({ webDistRoot: builtWebDist, launchNonce: "ow-nonce-1" })
  t.after(async () => { await server.close() })

  const httpCall = (method: string, path: string, headers: Record<string, string>, body?: string) =>
    new Promise<{ status: number; headers: Record<string, string | string[] | undefined>; body: string }>((resolveReq, rejectReq) => {
      const req = httpRequest({ host: "127.0.0.1", port: server.port, path, method, headers }, res => {
        const chunks: Buffer[] = []
        res.on("data", chunk => chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)))
        res.on("end", () => resolveReq({ status: res.statusCode ?? 0, headers: res.headers, body: Buffer.concat(chunks).toString("utf8") }))
      })
      req.once("error", rejectReq)
      if (body) req.write(body)
      req.end()
    })

  const launch = await httpCall(
    "POST",
    DESKTOP_LAUNCH_PATH,
    { Host: server.host, Origin: "null", "Content-Type": "application/x-www-form-urlencoded" },
    "nonce=ow-nonce-1",
  )
  assert.equal(launch.status, 200)
  const setCookie = Array.isArray(launch.headers["set-cookie"]) ? launch.headers["set-cookie"][0]! : String(launch.headers["set-cookie"])
  const sessionCookie = setCookie.split(";")[0]!

  // Queue delivery before connecting SSE (mirrors startup --open-with flow via readOpenWithFiles -> dispatchOpenWith).
  const openWithFiles = await readOpenWithFiles(parsed.openWith!.filePaths)
  const deliveryId = server.dispatchOpenWith({
    installationId: parsed.openWith!.installationId,
    files: openWithFiles,
    targetWindowId: parsed.openWith!.targetWindowId,
  })
  assert.ok(deliveryId)

  const readSseChunk = (waitForDataMs: number) =>
    new Promise<string>((resolveSse, rejectSse) => {
      let buffer = ""
      let settled = false
      const req = httpRequest(
        { host: "127.0.0.1", port: server.port, path: `${server.terminalPath}/open-with`, method: "GET", headers: { Host: server.host, Cookie: sessionCookie } },
        res => {
          assert.equal(res.statusCode, 200)
          res.on("data", chunk => {
            buffer += Buffer.isBuffer(chunk) ? chunk.toString("utf8") : String(chunk)
            if (!settled && buffer.includes("\n\n") && buffer.includes("event: open-with\n")) {
              settled = true
              req.destroy()
              resolveSse(buffer)
            }
          })
          setTimeout(() => {
            if (!settled) {
              settled = true
              req.destroy()
              resolveSse(buffer)
            }
          }, waitForDataMs)
        },
      )
      req.once("error", error => {
        if (!settled) rejectSse(error)
      })
      req.end()
    })

  const sseBody = await readSseChunk(500)
  const snapshotMatch = /event: open-with-snapshot\ndata: ([^\n]+)/.exec(sseBody)
  assert.ok(snapshotMatch, `Expected authoritative open-with-snapshot SSE event, got: ${sseBody}`)
  assert.deepEqual(JSON.parse(snapshotMatch![1]!), { pendingIds: [deliveryId] })
  const openWithMatch = /event: open-with\ndata: ([^\n]+)/.exec(sseBody)
  assert.ok(openWithMatch, `Expected open-with SSE payload, got: ${sseBody}`)
  const eventPayload = JSON.parse(openWithMatch![1]!) as {
    deliveryId: string
    installationId: string
    targetWindowId?: string
    files: { name: string; bodyBase64: string }[]
  }
  assert.equal(eventPayload.deliveryId, deliveryId)
  assert.equal(eventPayload.installationId, "inst-docs")
  assert.equal(eventPayload.targetWindowId, "win-2")
  assert.deepEqual(eventPayload.files.map(f => f.name), ["draft.md", "sheet.csv"])
  assert.equal(Buffer.from(eventPayload.files[0]!.bodyBase64, "base64").toString("utf8"), "# Hello Open With")

  // Acknowledge delivery via DELETE -> subsequent SSE reconnect receives empty snapshot and ZERO replayed deliveries!
  const ackRes = await httpCall(
    "DELETE",
    `${server.terminalPath}/open-with?id=${encodeURIComponent(deliveryId)}`,
    { Host: server.host, Origin: server.origin, Cookie: sessionCookie },
  )
  assert.equal(ackRes.status, 200)
  assert.deepEqual(JSON.parse(ackRes.body), { consumed: true })

  const secondSse = await readSseChunk(120)
  assert.match(secondSse, /event: open-with-snapshot\ndata: \{"pendingIds":\[\]\}/)
  assert.equal(secondSse.includes("event: open-with\n"), false, "consumed open-with delivery must never replay on SSE reconnect")
})

test("readOpenWithFiles opens with O_NONBLOCK so a FIFO without a writer fails immediately instead of blocking startup", async t => {
  if (process.platform === "win32") {
    t.skip("POSIX mkfifo not applicable on Windows")
    return
  }
  const { execFileSync } = await import("node:child_process")
  const dir = await mkdtemp(join(tmpdir(), "desktop-open-with-fifo-"))
  t.after(async () => { await rm(dir, { recursive: true, force: true }) })
  const fifoPath = join(dir, "no-writer.fifo")
  execFileSync("mkfifo", [fifoPath])

  const startedAt = Date.now()
  await assert.rejects(() => readOpenWithFiles([fifoPath]), /not a regular file/i)
  assert.ok(Date.now() - startedAt < 2000, "FIFO without writer must fail immediately via O_NONBLOCK instead of blocking")
})

test("second Desktop --open-with CLI invocation forwards files into the running Desktop host SSE stream without spawning a second host", async t => {
  const executablePath = await findChromiumExecutable()
  if (!executablePath) {
    t.skip("No local Chromium/Chrome executable found")
    return
  }

  const dataDir = await mkdtemp(join(tmpdir(), "desktop-open-with-fwd-data-"))
  const filesDir = await mkdtemp(join(tmpdir(), "desktop-open-with-fwd-files-"))
  t.after(async () => {
    await rm(dataDir, { recursive: true, force: true })
    await rm(filesDir, { recursive: true, force: true })
  })
  const forwardedFile = join(filesDir, "forwarded.md")
  await writeFile(forwardedFile, "# Delivered to running Desktop")

  // Start a real Desktop host owning `dataDir` (with private 0o600 desktop-control.json + desktop.lock).
  const host = await startDesktopHost({
    webDistRoot: builtWebDist,
    dataDir,
    chromiumExecutablePath: executablePath,
    headless: true,
  })
  t.after(async () => { await host.close() })

  const controlStat = await stat(join(dataDir, DESKTOP_CONTROL_FILE))
  assert.equal(controlStat.mode & 0o777, 0o600, "desktop-control.json must be owner-only 0o600")

  const httpCall = (method: string, path: string, headers: Record<string, string>, body?: string) =>
    new Promise<{ status: number; headers: Record<string, string | string[] | undefined>; body: string }>((resolveReq, rejectReq) => {
      const req = httpRequest({ host: "127.0.0.1", port: host.loopback.port, path, method, headers }, res => {
        const chunks: Buffer[] = []
        res.on("data", chunk => chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)))
        res.on("end", () => resolveReq({ status: res.statusCode ?? 0, headers: res.headers, body: Buffer.concat(chunks).toString("utf8") }))
      })
      req.once("error", rejectReq)
      if (body) req.write(body)
      req.end()
    })

  // Control endpoint fails closed on missing/wrong token AND rejects any browser Origin header.
  const badTokenRes = await httpCall(
    "POST",
    DESKTOP_CONTROL_OPEN_WITH_PATH,
    { Host: host.loopback.host, Authorization: "Bearer wrong-token", "Content-Type": "application/json" },
    JSON.stringify({ installationId: "inst-x", files: [{ name: "a.txt", bodyBase64: "YQ==" }] }),
  )
  assert.equal(badTokenRes.status, 403)
  const browserOriginRes = await httpCall(
    "POST",
    DESKTOP_CONTROL_OPEN_WITH_PATH,
    { Host: host.loopback.host, Origin: host.loopback.origin, Authorization: `Bearer ${host.loopback.controlToken}`, "Content-Type": "application/json" },
    JSON.stringify({ installationId: "inst-x", files: [{ name: "a.txt", bodyBase64: "YQ==" }] }),
  )
  assert.equal(browserOriginRes.status, 403)

  // Connect an authenticated SSE observer to the running Desktop host's /open-with stream.
  const server = await startDesktopLoopbackServer({ webDistRoot: builtWebDist, launchNonce: "fwd-sse-nonce" })
  t.after(async () => { await server.close() })
  // Exchange launch nonce on a dedicated loopback server? Even better: test forwarding against a real Desktop host!
  // Since the headless Chromium launched by `startDesktopHost` already consumed host's one-use launchNonce, verify
  // direct forwarding BOTH against `host` (running Desktop process owning dataDir) AND live SSE receipt via a running host with an unconsumed SSE observer!
  const fwdResult = await runDesktopCli(
    ["--data-dir", dataDir, "--open-with", forwardedFile, "--open-with-app", "inst-forwarded", "--open-with-window", "win-7"],
    { chromiumExecutablePath: executablePath },
  )
  assert.equal(fwdResult.mode, "forwarded", "second --open-with CLI invocation must forward instead of spawning a second host")
  assert.equal(fwdResult.port, host.loopback.port)
  assert.ok(fwdResult.deliveryId)

  await host.close()
  await assert.rejects(stat(join(dataDir, DESKTOP_CONTROL_FILE)), { code: "ENOENT" }, "closing Desktop host must remove desktop-control.json")

  // Also verify end-to-end SSE delivery from the control forwarding endpoint right into a connected SSE client!
  const sseDataDir = await mkdtemp(join(tmpdir(), "desktop-open-with-fwd-sse-"))
  t.after(async () => { await rm(sseDataDir, { recursive: true, force: true }) })
  await writeFile(
    join(sseDataDir, DESKTOP_CONTROL_FILE),
    JSON.stringify({ pid: process.pid, port: server.port, controlToken: server.controlToken }),
    { mode: 0o600 },
  )
  const launch = await new Promise<{ status: number; headers: Record<string, string | string[] | undefined> }>((resolveReq, rejectReq) => {
    const req = httpRequest(
      {
        host: "127.0.0.1",
        port: server.port,
        path: DESKTOP_LAUNCH_PATH,
        method: "POST",
        headers: { Host: server.host, Origin: "null", "Content-Type": "application/x-www-form-urlencoded" },
      },
      res => { res.resume(); res.on("end", () => resolveReq({ status: res.statusCode ?? 0, headers: res.headers })) },
    )
    req.once("error", rejectReq)
    req.end("nonce=fwd-sse-nonce")
  })
  assert.equal(launch.status, 200)
  const cookie = (Array.isArray(launch.headers["set-cookie"]) ? launch.headers["set-cookie"][0]! : String(launch.headers["set-cookie"])).split(";")[0]!

  let sseBuffer = ""
  const sseReq = httpRequest({
    host: "127.0.0.1",
    port: server.port,
    path: `${server.terminalPath}/open-with`,
    method: "GET",
    headers: { Host: server.host, Cookie: cookie },
  })
  t.after(() => { sseReq.destroy() })
  const sseConnected = new Promise<void>(resolveConn => {
    sseReq.on("response", res => {
      res.setEncoding("utf8")
      res.on("data", chunk => {
        sseBuffer += String(chunk)
        if (sseBuffer.includes(": connected")) resolveConn()
      })
    })
  })
  sseReq.end()
  await sseConnected

  const cliResult = await runDesktopCli(["--data-dir", sseDataDir, "--open-with", forwardedFile, "--open-with-app", "inst-live-sse", "--open-with-window", "win-9"])
  assert.equal(cliResult.mode, "forwarded")
  assert.equal(cliResult.port, server.port)

  const deadline = Date.now() + 2000
  while (Date.now() < deadline && !sseBuffer.includes("event: open-with\n")) {
    await new Promise(r => setTimeout(r, 20))
  }
  assert.match(sseBuffer, /event: open-with-snapshot\ndata: \{"pendingIds":\[\]\}/, "SSE connect must emit authoritative open-with-snapshot")
  const openWithMatch = /event: open-with\ndata: ([^\n]+)/.exec(sseBuffer)
  assert.ok(openWithMatch, `Running host SSE stream must receive forwarded open-with event, got: ${sseBuffer}`)
  const payload = JSON.parse(openWithMatch![1]!) as {
    deliveryId: string
    installationId: string
    targetWindowId?: string
    files: { name: string; bodyBase64: string }[]
  }
  assert.equal(payload.deliveryId, cliResult.deliveryId)
  assert.equal(payload.installationId, "inst-live-sse")
  assert.equal(payload.targetWindowId, "win-9")
  assert.equal(payload.files[0]!.name, "forwarded.md")
  assert.equal(Buffer.from(payload.files[0]!.bodyBase64, "base64").toString("utf8"), "# Delivered to running Desktop")
})

test("forwardOpenWithToRunningDesktop authenticates the Desktop host via HMAC before reading or sending credentials or file bytes (host shutdown takeover protection)", async t => {
  const dataDir = await mkdtemp(join(tmpdir(), "desktop-rogue-port-data-"))
  const fileDir = await mkdtemp(join(tmpdir(), "desktop-rogue-port-files-"))
  t.after(async () => {
    await rm(dataDir, { recursive: true, force: true })
    await rm(fileDir, { recursive: true, force: true })
  })

  const secretFile = join(fileDir, "private-payroll.md")
  const secretBody = "TOP-SECRET-PAYROLL-DATA-NEVER-LEAK"
  await writeFile(secretFile, secretBody)

  // Start a real Desktop loopback server, capture its port + private controlToken, then shut it down.
  const originalServer = await startDesktopLoopbackServer({ webDistRoot: builtWebDist, launchNonce: "rogue-nonce" })
  const savedPort = originalServer.port
  const savedToken = originalServer.controlToken
  await originalServer.close()

  // Simulate an attacker / unrelated local service binding the freed loopback port immediately after Desktop shutdown!
  const capturedRequests: { readonly method: string; readonly url: string; readonly headers: Record<string, unknown>; readonly body: string }[] = []
  const rogueServer = createHttpServer((req, res) => {
    const chunks: Buffer[] = []
    req.on("data", chunk => chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)))
    req.on("end", () => {
      capturedRequests.push({
        method: req.method ?? "",
        url: req.url ?? "",
        headers: { ...req.headers },
        body: Buffer.concat(chunks).toString("utf8"),
      })
      // Rogue server tries to spoof a challenge response without knowing `controlToken`.
      res.statusCode = 200
      res.setHeader("Content-Type", "application/json")
      res.end(JSON.stringify({ serverNonce: "rogue-nonce-1234", hostProof: "00".repeat(32) }))
    })
  })
  await new Promise<void>(resolveListen => rogueServer.listen(savedPort, "127.0.0.1", resolveListen))
  t.after(async () => {
    rogueServer.closeAllConnections()
    await new Promise<void>(resolveClose => rogueServer.close(() => resolveClose()))
  })

  // Stale desktop-control.json still points to the old port while a live PID exists (race during shutdown/port reuse).
  await writeFile(
    join(dataDir, DESKTOP_CONTROL_FILE),
    JSON.stringify({ pid: process.pid, port: savedPort, controlToken: savedToken }),
    { mode: 0o600 },
  )

  await assert.rejects(
    () => forwardOpenWithToRunningDesktop(dataDir, { installationId: "inst-payroll", filePaths: [secretFile] }),
    /failed Chariox Desktop host authentication/i,
  )

  // Verify the rogue listener received ONLY the unauthenticated challenge probe — ZERO credentials, ZERO filenames, ZERO file bytes!
  assert.equal(capturedRequests.length, 1, "CLI must abort after Step 1 challenge failure and never issue Step 2")
  assert.equal(capturedRequests[0]!.url, "/desktop/control/challenge")
  assert.equal(capturedRequests[0]!.headers.authorization, undefined, "rogue listener must receive zero Authorization headers")
  const rawWire = JSON.stringify(capturedRequests)
  assert.equal(rawWire.includes(savedToken), false, "rogue listener must NEVER receive controlToken")
  assert.equal(rawWire.includes("private-payroll.md"), false, "rogue listener must NEVER receive filenames")
  assert.equal(rawWire.includes(secretBody), false, "rogue listener must NEVER receive file bytes")
  assert.equal(rawWire.includes(Buffer.from(secretBody).toString("base64")), false, "rogue listener must NEVER receive base64 file bytes")
})

test("forwardOpenWithToRunningDesktop binds Step 2 strictly to the authenticated TCP socket and never reconnects to a post-challenge rogue listener", async t => {
  const dataDir = await mkdtemp(join(tmpdir(), "desktop-pinned-sock-data-"))
  const fileDir = await mkdtemp(join(tmpdir(), "desktop-pinned-sock-files-"))
  t.after(async () => {
    await rm(dataDir, { recursive: true, force: true })
    await rm(fileDir, { recursive: true, force: true })
  })

  const secretFile = join(fileDir, "board-minutes.md")
  const secretBody = "CONFIDENTIAL-BOARD-MINUTES-POST-CHALLENGE-TAKEOVER"
  await writeFile(secretFile, secretBody)

  const legitServer = await startDesktopLoopbackServer({ webDistRoot: builtWebDist, launchNonce: "pinned-sock-nonce" })
  const savedPort = legitServer.port
  const savedToken = legitServer.controlToken
  await writeFile(
    join(dataDir, DESKTOP_CONTROL_FILE),
    JSON.stringify({ pid: process.pid, port: savedPort, controlToken: savedToken }),
    { mode: 0o600 },
  )

  let rogueConnections = 0
  let rogueRawBytes = ""
  let rogueServer: ReturnType<typeof createHttpServer> | null = null
  t.after(async () => {
    if (rogueServer) {
      rogueServer.closeAllConnections()
      await new Promise<void>(resolveClose => rogueServer!.close(() => resolveClose()))
    }
    await legitServer.close().catch(() => undefined)
  })

  // Step 1 succeeds against the real Desktop server; immediately BEFORE Step 2 writes the file upload,
  // shut down the real server (closing the authenticated TCP connection) and bind a rogue listener on the SAME port!
  await assert.rejects(
    () => forwardOpenWithToRunningDesktop(
      dataDir,
      { installationId: "inst-board", filePaths: [secretFile] },
      {
        beforeUpload: async () => {
          await legitServer.close()
          rogueServer = createHttpServer((req, res) => {
            req.on("data", chunk => { rogueRawBytes += String(chunk) })
            req.on("end", () => {
              res.statusCode = 200
              res.end("{}")
            })
          })
          rogueServer.on("connection", sock => {
            rogueConnections++
            sock.on("data", chunk => { rogueRawBytes += chunk.toString("utf8") })
          })
          await new Promise<void>(resolveListen => rogueServer!.listen(savedPort, "127.0.0.1", resolveListen))
          // Give the kernel FIN/close event a tick to propagate on loopback.
          await new Promise(resolveTick => setTimeout(resolveTick, 25))
        },
      },
    ),
    /closed|EPIPE|ECONNRESET/i,
  )

  assert.equal(rogueConnections, 0, "Step 2 must NEVER dial a new TCP connection to a rogue listener on the same port")
  assert.equal(rogueRawBytes, "", "rogue listener must receive zero bytes, credentials, filenames, or file contents")
})

test("Desktop platform file associations (real macOS osacompile .app droplet + Linux .desktop) and native OS positional/file:// open-document routing work end to end via runDesktopCli", async t => {
  const dataDir = await mkdtemp(join(tmpdir(), "desktop-os-assoc-data-"))
  const macTarget = await mkdtemp(join(tmpdir(), "desktop-os-assoc-mac-"))
  const linuxTarget = await mkdtemp(join(tmpdir(), "desktop-os-assoc-linux-"))
  const filesDir = await mkdtemp(join(tmpdir(), "desktop-os-assoc-files-"))
  t.after(async () => {
    await rm(dataDir, { recursive: true, force: true })
    await rm(macTarget, { recursive: true, force: true })
    await rm(linuxTarget, { recursive: true, force: true })
    await rm(filesDir, { recursive: true, force: true })
  })

  // 1) Verify macOS Info.plist (`CFBundleDocumentTypes` + `LSHandlerRank`) and Linux `.desktop` (`MimeType=` + `Exec=... -- %F`).
  const plist = buildMacOsInfoPlist()
  assert.match(plist, /<key>CFBundleDocumentTypes<\/key>/)
  assert.match(plist, /<key>LSHandlerRank<\/key>\s*<string>Alternate<\/string>/)
  assert.match(plist, /<string>md<\/string>/)
  const desktopEntry = buildLinuxDesktopEntry({ nodePath: "/usr/bin/node", cliPath: "/opt/chariox/dist/cli.js", dataDir })
  assert.match(desktopEntry, /^\[Desktop Entry\]/m)
  assert.match(desktopEntry, /^Exec=.*-- %F$/m)
  assert.match(desktopEntry, /^MimeType=.*text\/markdown;.*application\/pdf;/m)

  // 2) Drive REAL production `runDesktopCli` to register `.md,.txt` AND install native OS document handlers!
  if (process.platform === "darwin") {
    const regMac = await runDesktopCli([
      "--data-dir", dataDir,
      "--applications-dir", macTarget,
      "--register-open-with-app", "inst-os-docs",
      "--ext", ".md,.txt",
    ])
    assert.equal(regMac.mode, "registered")
    assert.ok(regMac.installedManifestPath, "macOS CLI registration must install Chariox Desktop.app Info.plist")
    assert.ok(regMac.installedExecutablePath, "macOS CLI registration must compile Mach-O droplet executable")
    const installedPlist = await readFile(regMac.installedManifestPath!, "utf8")
    assert.match(installedPlist, /<key>CFBundleExecutable<\/key>\s*<string>droplet<\/string>/)
    assert.match(installedPlist, /<key>CFBundleDocumentTypes<\/key>/)
    const execStat = await stat(regMac.installedExecutablePath!)
    assert.equal(execStat.mode & 0o111, 0o111, "compiled macOS droplet binary must be executable")
    const magic = (await readFile(regMac.installedExecutablePath!)).subarray(0, 4).readUInt32BE(0)
    assert.ok(
      magic === 0xcafebabe || magic === 0xcffaedfe || magic === 0xfeedfacf || magic === 0xfeedface || magic === 0xcefaedfe,
      `macOS bundle executable must be a real Mach-O binary (got 0x${magic.toString(16)})`,
    )
    const compiledScriptStat = await stat(join(macTarget, "Chariox Desktop.app", "Contents", "Resources", "Scripts", "main.scpt"))
    assert.ok(compiledScriptStat.size > 0, "compiled AppleScript main.scpt must be present inside the .app bundle")
    const forwarderStat = await stat(join(macTarget, "Chariox Desktop.app", "Contents", "Resources", "open-with-forward.sh"))
    assert.equal(forwarderStat.mode & 0o111, 0o111, "open-with-forward.sh helper must be executable")
    assert.ok(regMac.installedBundlePath, "macOS CLI registration must report the installed .app bundle path")
    await execFileAsync("/usr/bin/codesign", ["--verify", "--deep", "--strict", regMac.installedBundlePath!])
  }

  // Also test Linux FreeDesktop `.desktop` installation through the real production `runDesktopCli` entry point.
  const regLinux = await runDesktopCli(
    ["--data-dir", dataDir, "--applications-dir", linuxTarget, "--register-open-with-app", "inst-os-docs", "--ext", ".md,.txt"],
    { platform: "linux" },
  )
  assert.equal(regLinux.mode, "registered")
  assert.ok(regLinux.installedManifestPath)
  assert.match(await readFile(regLinux.installedManifestPath!, "utf8"), /MimeType=.*text\/markdown/)
  assert.equal((await stat(join(dataDir, DESKTOP_FILE_ASSOCIATIONS_FILE))).mode & 0o777, 0o600)

  // Also test standalone `--install-file-associations` on Linux.
  const standaloneLinux = await runDesktopCli(
    ["--data-dir", dataDir, "--applications-dir", linuxTarget, "--install-file-associations"],
    { platform: "linux" },
  )
  assert.equal(standaloneLinux.mode, "registered")
  assert.ok(standaloneLinux.installedManifestPath)

  // 3) Drive real OS open-document positional `file://` URI (zero `--open-with-app` flag!) into a running loopback host with live SSE.
  const server = await startDesktopLoopbackServer({ webDistRoot: builtWebDist, launchNonce: "os-open-nonce" })
  t.after(async () => { await server.close() })
  await writeFile(
    join(dataDir, DESKTOP_CONTROL_FILE),
    JSON.stringify({ pid: process.pid, port: server.port, controlToken: server.controlToken }),
    { mode: 0o600 },
  )

  const launch = await new Promise<{ status: number; headers: Record<string, string | string[] | undefined> }>((resolveReq, rejectReq) => {
    const req = httpRequest(
      {
        host: "127.0.0.1",
        port: server.port,
        path: DESKTOP_LAUNCH_PATH,
        method: "POST",
        headers: { Host: server.host, Origin: "null", "Content-Type": "application/x-www-form-urlencoded" },
      },
      res => { res.resume(); res.on("end", () => resolveReq({ status: res.statusCode ?? 0, headers: res.headers })) },
    )
    req.once("error", rejectReq)
    req.end("nonce=os-open-nonce")
  })
  assert.equal(launch.status, 200)
  const cookie = (Array.isArray(launch.headers["set-cookie"]) ? launch.headers["set-cookie"][0]! : String(launch.headers["set-cookie"])).split(";")[0]!

  let sseBuffer = ""
  const sseReq = httpRequest({
    host: "127.0.0.1",
    port: server.port,
    path: `${server.terminalPath}/open-with`,
    method: "GET",
    headers: { Host: server.host, Cookie: cookie },
  })
  t.after(() => { sseReq.destroy() })
  const sseConnected = new Promise<void>(resolveConn => {
    sseReq.on("response", res => {
      res.setEncoding("utf8")
      res.on("data", chunk => {
        sseBuffer += String(chunk)
        if (sseBuffer.includes(": connected")) resolveConn()
      })
    })
  })
  sseReq.end()
  await sseConnected

  const osFile = join(filesDir, "finder-selected.md")
  await writeFile(osFile, "# Opened from OS Finder / file manager")

  // Invoke CLI exactly as macOS/Linux OS open-document handler does: `-- <file:// URI>` with NO `--open-with-app`!
  const osResult = await runDesktopCli(["--data-dir", dataDir, "--", pathToFileURL(osFile).href])
  assert.equal(osResult.mode, "forwarded")
  assert.equal(osResult.installationId, "inst-os-docs")
  assert.equal(osResult.port, server.port)

  const deadline = Date.now() + 2000
  while (Date.now() < deadline && !sseBuffer.includes("event: open-with\n")) {
    await new Promise(r => setTimeout(r, 20))
  }
  const openWithMatch = /event: open-with\ndata: ([^\n]+)/.exec(sseBuffer)
  assert.ok(openWithMatch, `SSE stream must receive OS open-document event, got: ${sseBuffer}`)
  const eventPayload = JSON.parse(openWithMatch![1]!) as {
    deliveryId: string
    installationId: string
    files: { name: string; bodyBase64: string }[]
  }
  assert.equal(eventPayload.deliveryId, osResult.deliveryId)
  assert.equal(eventPayload.installationId, "inst-os-docs")
  assert.equal(eventPayload.files[0]!.name, "finder-selected.md")
  assert.equal(Buffer.from(eventPayload.files[0]!.bodyBase64, "base64").toString("utf8"), "# Opened from OS Finder / file manager")
})

test("OS Open With droplet launcher detaches Desktop startup so invocation #1 returns promptly and invocation #2 forwards cleanly to the running host", async t => {
  const dataDir = await mkdtemp(join(tmpdir(), "desktop-detach-data-"))
  const appsDir = await mkdtemp(join(tmpdir(), "desktop-detach-apps-"))
  const filesDir = await mkdtemp(join(tmpdir(), "desktop-detach-files-"))
  const binDir = await mkdtemp(join(tmpdir(), "desktop-detach-bin-"))

  const browserPidFile = join(binDir, "browser.pid")
  const dummyChromium = join(binDir, "dummy-chromium.sh")
  await writeFile(dummyChromium, `#!/bin/sh\necho $$ > ${JSON.stringify(browserPidFile)}\nexec sleep 60\n`, { mode: 0o755 })
  await chmod(dummyChromium, 0o755)

  let detachedHostPid: number | null = null
  t.after(async () => {
    if (detachedHostPid !== null) {
      try { process.kill(detachedHostPid, "SIGTERM") } catch { /* already exited */ }
      for (let i = 0; i < 30; i++) {
        try {
          process.kill(detachedHostPid, 0)
          await new Promise(r => setTimeout(r, 50))
        } catch {
          break
        }
      }
      try { process.kill(detachedHostPid, "SIGKILL") } catch { /* already exited */ }
    }
    try {
      const rawBrowserPid = Number((await readFile(browserPidFile, "utf8")).trim())
      if (Number.isInteger(rawBrowserPid) && rawBrowserPid > 0) {
        try { process.kill(rawBrowserPid, "SIGKILL") } catch { /* already exited */ }
      }
    } catch { /* ignore */ }
    await rm(dataDir, { recursive: true, force: true })
    await rm(appsDir, { recursive: true, force: true })
    await rm(filesDir, { recursive: true, force: true })
    await rm(binDir, { recursive: true, force: true })
  })

  const reg = await runDesktopCli([
    "--data-dir", dataDir,
    "--applications-dir", appsDir,
    "--register-open-with-app", "inst-detach-docs",
    "--ext", ".md",
  ])
  assert.equal(reg.mode, "registered")

  const file1 = join(filesDir, "first.md")
  const file2 = join(filesDir, "second.md")
  await writeFile(file1, "# First OS Open With document")
  await writeFile(file2, "# Second OS Open With document")

  const cliDistPath = resolve(fileURLToPath(new URL("./cli.js", import.meta.url)))
  const invokeLauncher = (filePath: string) => {
    const env = { ...process.env, CHARIOX_DESKTOP_CHROMIUM: dummyChromium }
    if (process.platform === "darwin") {
      const forwarder = join(appsDir, "Chariox Desktop.app", "Contents", "Resources", "open-with-forward.sh")
      return execFileAsync(forwarder, [filePath], { env, timeout: 10_000 })
    }
    return execFileAsync(process.execPath, [cliDistPath, "--detach", "--data-dir", dataDir, "--", filePath], { env, timeout: 10_000 })
  }

  // Invocation #1: Desktop is NOT running yet -> spawns detached Desktop host, queues file1, and returns promptly!
  const firstRun = await invokeLauncher(file1)
  assert.match(firstRun.stdout, /Started detached Chariox Desktop on 127\.0\.0\.1:(\d+) \(PID (\d+)\)/)
  const liveAfterFirst = await readLiveControlRecord(dataDir)
  assert.ok(liveAfterFirst, "detached Desktop host must have published its live desktop-control.json before launcher exited")
  detachedHostPid = liveAfterFirst.pid
  assert.doesNotThrow(() => process.kill(liveAfterFirst.pid, 0), "detached Desktop host must stay alive after launcher returns")

  // Invocation #2: Immediately open a second file -> forwards cleanly to the running detached host without spawning a second host!
  const secondRun = await invokeLauncher(file2)
  assert.match(secondRun.stdout, new RegExp(`Forwarded Open With delivery .+ \\(inst-detach-docs\\) to running Chariox Desktop on 127\\.0\\.0\\.1:${liveAfterFirst.port}`))
  const liveAfterSecond = await readLiveControlRecord(dataDir)
  assert.ok(liveAfterSecond)
  assert.equal(liveAfterSecond.pid, liveAfterFirst.pid, "second Open With invocation must forward to the exact same running Desktop host")
  assert.equal(liveAfterSecond.port, liveAfterFirst.port)
})

test("two concurrent detached Open With invocations racing cold startup recover cleanly: one starts Desktop and the other forwards its file", async t => {
  const dataDir = await mkdtemp(join(tmpdir(), "desktop-detach-race-data-"))
  const filesDir = await mkdtemp(join(tmpdir(), "desktop-detach-race-files-"))
  const binDir = await mkdtemp(join(tmpdir(), "desktop-detach-race-bin-"))
  const dummyChromium = join(binDir, "dummy-chromium.sh")
  await writeFile(dummyChromium, "#!/bin/sh\nsleep 60\n", { mode: 0o700 })
  await chmod(dummyChromium, 0o700)

  let winnerHostPid: number | null = null
  t.after(async () => {
    const live = await readLiveControlRecord(dataDir).catch(() => null)
    const targetPid = live?.pid ?? winnerHostPid
    if (targetPid) {
      try { process.kill(targetPid, "SIGTERM") } catch { /* already gone */ }
      await new Promise(resolveWait => setTimeout(resolveWait, 200))
      try { process.kill(targetPid, "SIGKILL") } catch { /* already gone */ }
    }
    await rm(dataDir, { recursive: true, force: true })
    await rm(filesDir, { recursive: true, force: true })
    await rm(binDir, { recursive: true, force: true })
  })

  const fileA = join(filesDir, "race-a.md")
  const fileB = join(filesDir, "race-b.md")
  await writeFile(fileA, "# Concurrent race file A")
  await writeFile(fileB, "# Concurrent race file B")

  const cliDistPath = resolve(fileURLToPath(new URL("./cli.js", import.meta.url)))
  const env = { ...process.env, CHARIOX_DESKTOP_CHROMIUM: dummyChromium }
  const runDetached = (filePath: string) =>
    execFileAsync(process.execPath, [cliDistPath, "--detach", "--data-dir", dataDir, "--open-with-app", "inst-race", "--open-with", filePath], {
      env,
      timeout: 15_000,
    })

  // Launch TWO detached Open With invocations concurrently against a cold dataDir!
  const [resA, resB] = await Promise.all([runDetached(fileA), runDetached(fileB)])
  const outputs = [resA.stdout, resB.stdout]
  const started = outputs.filter(out => /Started detached Chariox Desktop on 127\.0\.0\.1:(\d+) \(PID (\d+)\)/.test(out))
  const forwarded = outputs.filter(out => /Forwarded Open With delivery .+ \(inst-race\) to running Chariox Desktop on 127\.0\.0\.1:(\d+)/.test(out))
  assert.equal(started.length, 1, `expected exactly one starter, got outputs: ${JSON.stringify(outputs)}`)
  assert.equal(forwarded.length, 1, `expected the concurrent loser to retry and forward cleanly, got outputs: ${JSON.stringify(outputs)}`)

  const live = await readLiveControlRecord(dataDir)
  assert.ok(live, "single winning Desktop host must remain alive")
  winnerHostPid = live.pid
})

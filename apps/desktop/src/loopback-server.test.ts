// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { spawn } from "node:child_process"
import { chmod, mkdir, mkdtemp, readdir, readFile, rm, stat, writeFile } from "node:fs/promises"
import { createServer as createHttpServer, request as httpRequest } from "node:http"
import { createConnection, type AddressInfo } from "node:net"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import test from "node:test"
import { fileURLToPath, pathToFileURL } from "node:url"

import {
  buildDesktopShellChromiumArgs,
  CLIENT_VIEW_CHROMIUM_ARGS,
  CLIENT_VIEW_CHROMIUM_PREFERENCES,
  DESKTOP_SHELL_CHROMIUM_ARGS,
} from "./av1-chromium-policy.js"
import {
  buildChromiumLaunchArgs,
  findChromiumExecutable,
  launchRestrictedChromium,
  preparePersistentProfile,
  prepareRestrictedProfile,
  writeLaunchBootstrapFile,
} from "./chromium-launcher.js"
import {
  DESKTOP_CHROMIUM_PID_FILE,
  DESKTOP_LOCK_FILE,
  DESKTOP_LOCK_SALT_FILE,
  DESKTOP_STATE_FILE,
  readOrCreateLockSalt,
  startDesktopHost,
} from "./desktop-host.js"
import {
  APP_VIEW_HOST_PATH,
  TRUSTED_APP_VIEW_HOST_PATH,
  DESKTOP_LAUNCH_PATH,
  DESKTOP_TERMINAL_PATH,
  startDesktopLoopbackServer,
} from "./loopback-server.js"

const builtWebDist = resolve(fileURLToPath(new URL("../../ui/dist", import.meta.url)))

function rawHttp(options: {
  readonly port: number
  readonly path: string
  readonly method?: string
  readonly headers?: Record<string, string>
  readonly body?: string
}): Promise<{ readonly status: number; readonly headers: Record<string, string | string[] | undefined>; readonly body: string }> {
  return new Promise((resolveReq, rejectReq) => {
    const bodyBuf = options.body !== undefined ? Buffer.from(options.body, "utf8") : undefined
    const req = httpRequest(
      {
        host: "127.0.0.1",
        port: options.port,
        path: options.path,
        method: options.method ?? "GET",
        headers: {
          ...(bodyBuf ? { "Content-Length": String(bodyBuf.byteLength) } : {}),
          ...options.headers,
        },
      },
      res => {
        const chunks: Buffer[] = []
        res.on("data", chunk => chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)))
        res.on("end", () => {
          resolveReq({
            status: res.statusCode ?? 0,
            headers: res.headers,
            body: Buffer.concat(chunks).toString("utf8"),
          })
        })
      },
    )
    req.once("error", rejectReq)
    if (bodyBuf) req.write(bodyBuf)
    req.end()
  })
}

test("loopback server enforces exact Host, Origin, POST-only one-use nonce exchange, path traversal, and unseeded relay CSP", async t => {
  const server = await startDesktopLoopbackServer({ webDistRoot: builtWebDist, launchNonce: "test-nonce-123" })
  t.after(async () => { await server.close() })

  // 1. Wrong Host headers (DNS rebinding / localhost / wrong port) fail closed with 403.
  for (const badHost of ["evil.test:80", `localhost:${server.port}`, `127.0.0.1:${server.port + 1}`, "127.0.0.1"]) {
    const res = await rawHttp({ port: server.port, path: "/", headers: { Host: badHost } })
    assert.equal(res.status, 403, `Host ${badHost} must be rejected`)
  }

  // 2. Foreign Origin and opaque Origin: null fail closed with 403 on ordinary routes; never emits CORS wildcard.
  for (const badOrigin of ["https://evil.test", "http://localhost:3000", "null"]) {
    const res = await rawHttp({ port: server.port, path: "/", headers: { Host: server.host, Origin: badOrigin } })
    assert.equal(res.status, 403, `Origin ${badOrigin} must be rejected`)
    assert.equal(res.headers["access-control-allow-origin"], undefined)
  }

  // 3. POST to non-launch paths is rejected; GET to /desktop/launch is rejected (no query-string nonces!).
  const postRoot = await rawHttp({ port: server.port, path: "/", method: "POST", headers: { Host: server.host } })
  assert.equal(postRoot.status, 405)
  const getLaunch = await rawHttp({ port: server.port, path: `${DESKTOP_LAUNCH_PATH}?nonce=test-nonce-123`, headers: { Host: server.host } })
  assert.equal(getLaunch.status, 405, "GET /desktop/launch must be refused so nonces never travel in URLs")

  // 4. Path traversal is rejected fail-closed.
  for (const badPath of ["/../package.json", "/%2e%2e/package.json", "/assets/..%2fpackage.json", "/assets/%00index.html"]) {
    const res = await rawHttp({ port: server.port, path: badPath, headers: { Host: server.host } })
    assert.ok(res.status === 403 || res.status === 404, `Traversal path ${badPath} rejected (got ${res.status})`)
  }

  // 5. Foreign origins and missing/wrong POST launch nonces fail closed with 403.
  const foreignPost = await rawHttp({
    port: server.port,
    path: DESKTOP_LAUNCH_PATH,
    method: "POST",
    headers: { Host: server.host, Origin: "https://evil.test", "Content-Type": "application/x-www-form-urlencoded" },
    body: "nonce=test-nonce-123",
  })
  assert.equal(foreignPost.status, 403)
  const noNonce = await rawHttp({
    port: server.port,
    path: DESKTOP_LAUNCH_PATH,
    method: "POST",
    headers: { Host: server.host, Origin: "null", "Content-Type": "application/x-www-form-urlencoded" },
    body: "",
  })
  assert.equal(noNonce.status, 403)
  const badNonce = await rawHttp({
    port: server.port,
    path: DESKTOP_LAUNCH_PATH,
    method: "POST",
    headers: { Host: server.host, Origin: "null", "Content-Type": "application/x-www-form-urlencoded" },
    body: "nonce=wrong",
  })
  assert.equal(badNonce.status, 403)

  // 6. Valid one-use POST nonce (including Origin: null from private file:// bootstrap) exchanges for an HttpOnly
  //    SameSite=Strict cookie scoped strictly to this instance's unguessable terminalPath (never Path=/)
  //    and returns a same-origin location.replace page so SameSite=Strict sends the cookie cleanly.
  const firstLaunch = await rawHttp({
    port: server.port,
    path: DESKTOP_LAUNCH_PATH,
    method: "POST",
    headers: { Host: server.host, Origin: "null", "Content-Type": "application/x-www-form-urlencoded" },
    body: "nonce=test-nonce-123",
  })
  assert.equal(firstLaunch.status, 200)
  assert.match(firstLaunch.body, /window\.location\.replace/)
  assert.match(firstLaunch.body, new RegExp(server.terminalPath.replaceAll("/", "\\/")))
  assert.match(server.terminalPath, /^\/terminal\/desktop-[0-9a-f]{32}$/)
  const setCookie = Array.isArray(firstLaunch.headers["set-cookie"]) ? firstLaunch.headers["set-cookie"][0] : firstLaunch.headers["set-cookie"]
  assert.ok(setCookie, "launch exchange must set a Desktop session cookie")
  assert.match(setCookie, new RegExp(`^${server.sessionCookieName}=[^;]+; HttpOnly; SameSite=Strict; Path=${server.terminalPath}$`))
  assert.doesNotMatch(setCookie, /Path=\/(?:;|$)/, "Desktop session cookie must never use root Path=/")
  const sessionCookie = setCookie.split(";")[0]!

  // 6b. Loading and reloading the exact instance terminalPath with the session cookie serves attested Desktop bootstrap HTML
  //     whose CSP permits ordinary wss: relays and unseeded loopback WS relays without requiring a startup seed.
  for (let load = 0; load < 2; load++) {
    const terminalDoc = await rawHttp({ port: server.port, path: server.terminalPath, headers: { Host: server.host, Origin: server.origin, Cookie: sessionCookie } })
    assert.equal(terminalDoc.status, 200, `terminal document load #${load + 1} succeeds`)
    assert.match(terminalDoc.body, /data-chariox-document-script="desktop-attestation"/)
    assert.match(terminalDoc.body, /"containment":"av1-restricted-chromium"/)
    assert.match(terminalDoc.body, /"controlPlane":"local"/)
    assert.match(terminalDoc.body, new RegExp(`"loopbackPort":${server.port}`))
    assert.equal(terminalDoc.headers["cross-origin-opener-policy"], "same-origin")
    assert.equal(terminalDoc.headers["cross-origin-embedder-policy"], "require-corp")
    assert.equal(terminalDoc.headers["cross-origin-resource-policy"], "same-origin")
    assert.equal(terminalDoc.headers["x-dns-prefetch-control"], "off")
    assert.equal(terminalDoc.headers["access-control-allow-origin"], undefined)
    const csp = String(terminalDoc.headers["content-security-policy"] ?? "")
    assert.match(csp, /'sha256-/)
    assert.match(csp, /connect-src[^;]*wss:/)
    assert.match(csp, /connect-src[^;]*ws:\/\/127\.0\.0\.1:\*/)
  }

  // 6c. Loading terminalPath without the session cookie never receives Desktop attestation injection or loopback WS relaxations.
  const unauthenticatedTerminal = await rawHttp({ port: server.port, path: server.terminalPath, headers: { Host: server.host } })
  assert.equal(unauthenticatedTerminal.status, 200)
  assert.doesNotMatch(unauthenticatedTerminal.body, /__charioxDesktopHost/)
  assert.doesNotMatch(unauthenticatedTerminal.body, /data-chariox-document-script="desktop-attestation"/)
  assert.doesNotMatch(String(unauthenticatedTerminal.headers["content-security-policy"] ?? ""), /ws:\/\/127\.0\.0\.1:\*/)

  // 7. Replaying the same POST launch nonce a second time fails closed with 403.
  const replay = await rawHttp({
    port: server.port,
    path: DESKTOP_LAUNCH_PATH,
    method: "POST",
    headers: { Host: server.host, Origin: "null", "Content-Type": "application/x-www-form-urlencoded" },
    body: "nonce=test-nonce-123",
  })
  assert.equal(replay.status, 403, "launch nonce must be strictly single-use")

  // 8. Non-entry routes (/index.html, /terminal, /settings, /) NEVER receive Desktop attestation injection even with the session cookie.
  for (const nonEntryPath of ["/", "/index.html", DESKTOP_TERMINAL_PATH, "/settings"]) {
    const res = await rawHttp({ port: server.port, path: nonEntryPath, headers: { Host: server.host, Cookie: sessionCookie } })
    assert.equal(res.status, 200)
    assert.doesNotMatch(res.body, /__charioxDesktopHost/, `${nonEntryPath} must never receive __charioxDesktopHost`)
    assert.doesNotMatch(res.body, /data-chariox-document-script="desktop-attestation"/, `${nonEntryPath} must never receive Desktop attestation`)
  }

  // 9. /assets/app-view-host/host.html serves exact HOST_CSP + frame-ancestors 'self' and NEVER desktop attestation.
  const appHost = await rawHttp({ port: server.port, path: APP_VIEW_HOST_PATH, headers: { Host: server.host, Cookie: sessionCookie } })
  assert.equal(appHost.status, 200)
  assert.doesNotMatch(appHost.body, /__charioxDesktopHost/)
  const hostCsp = String(appHost.headers["content-security-policy"] ?? "")
  assert.match(hostCsp, /default-src 'none'/)
  assert.match(hostCsp, /connect-src 'none'/)
  assert.match(hostCsp, /frame-ancestors 'self'/)
  assert.equal(appHost.headers["x-dns-prefetch-control"], "off")

  // 10. The trusted-App host (kernel-decided tier) gets its own build-owned policy; AV1's host above is unchanged.
  const trustedHost = await rawHttp({ port: server.port, path: TRUSTED_APP_VIEW_HOST_PATH, headers: { Host: server.host, Cookie: sessionCookie } })
  assert.equal(trustedHost.status, 200)
  assert.doesNotMatch(trustedHost.body, /__charioxDesktopHost/)
  const trustedCsp = String(trustedHost.headers["content-security-policy"] ?? "")
  assert.match(trustedCsp, /connect-src https:;/)
  assert.match(trustedCsp, /frame-src 'none'/)
  assert.match(trustedCsp, /frame-ancestors 'self'/)
})

test("loopback server fails closed with 500 if /assets/app-view-host/host.html lacks its CSP meta tag", async t => {
  const root = await mkdtemp(join(tmpdir(), "desktop-bad-host-"))
  t.after(async () => { await rm(root, { recursive: true, force: true }) })
  await mkdir(join(root, "assets", "app-view-host"), { recursive: true })
  await writeFile(join(root, "index.html"), "<!doctype html><html><head></head><body></body></html>")
  await writeFile(join(root, "assets", "app-view-host", "host.html"), "<!doctype html><title>Tampered</title>")

  const server = await startDesktopLoopbackServer({ webDistRoot: root })
  t.after(async () => { await server.close() })

  const res = await rawHttp({ port: server.port, path: APP_VIEW_HOST_PATH, headers: { Host: server.host } })
  assert.equal(res.status, 500)
})

test("AV1 Chromium policy matches OSS, Desktop shell allows named relays, and launch args forbid argv credentials", async t => {
  const profileDir = await prepareRestrictedProfile()
  t.after(async () => { await rm(profileDir, { recursive: true, force: true }) })

  const prefs = JSON.parse(await readFile(join(profileDir, "Default", "Preferences"), "utf8"))
  assert.deepEqual(prefs, CLIENT_VIEW_CHROMIUM_PREFERENCES)

  // Private 0o600 bootstrap file inside 0o700 profile directory is accepted with zero credentials on argv.
  const bootstrapFile = await writeLaunchBootstrapFile(profileDir, "http://127.0.0.1:4321/desktop/launch", "secret-nonce-xyz")
  const bootstrapStat = await stat(bootstrapFile)
  assert.equal(bootstrapStat.mode & 0o777, 0o600, "launch bootstrap file must be owner-read-only 0o600")
  const desktopArgs = buildChromiumLaunchArgs({ profileDir, launchUrl: pathToFileURL(bootstrapFile).href })
  assert.ok(desktopArgs.includes("--no-proxy-server"))
  assert.ok(
    desktopArgs.includes("--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1, EXCLUDE [::1]"),
    "default Desktop Chromium launch must enforce strict loopback-only AV1 host-resolver rules",
  )
  assert.equal(desktopArgs.some(arg => arg.includes("secret-nonce-xyz") || arg.includes("nonce=")), false, "Chromium argv must contain zero launch credentials")
  assert.ok(desktopArgs.includes(`--user-data-dir=${profileDir}`))
  assert.deepEqual([...DESKTOP_SHELL_CHROMIUM_ARGS], [...CLIENT_VIEW_CHROMIUM_ARGS])

  // Query parameters, foreign origins, and file:// targets outside the private dir are strictly rejected.
  assert.throws(() => buildChromiumLaunchArgs({ profileDir, launchUrl: "http://127.0.0.1:4321/desktop/launch?nonce=abc" }), /query or fragment/)
  assert.throws(() => buildChromiumLaunchArgs({ profileDir, launchUrl: "https://evil.test/" }), /private bootstrap file or 127\.0\.0\.1/)
  assert.throws(() => buildChromiumLaunchArgs({ profileDir, launchUrl: "file:///etc/hosts" }), /private Desktop directory/)

  // Persistent profile merges AV1 preferences without clobbering existing user profile keys.
  await writeFile(join(profileDir, "Default", "Preferences"), JSON.stringify({ custom_marker: "keep-me", net: { network_prediction_options: 0 } }), { mode: 0o600 })
  await preparePersistentProfile(profileDir)
  const mergedPrefs = JSON.parse(await readFile(join(profileDir, "Default", "Preferences"), "utf8")) as Record<string, unknown>
  assert.equal(mergedPrefs.custom_marker, "keep-me")
  assert.deepEqual(mergedPrefs.net, CLIENT_VIEW_CHROMIUM_PREFERENCES.net)

  {
    const ossLaunch = await import(import.meta.resolve("@chariox/app-view-host/chromium-launch.mjs")) as {
      clientViewChromiumArgs: readonly string[]
      clientViewChromiumPreferences: Record<string, unknown>
    }
    assert.deepEqual([...CLIENT_VIEW_CHROMIUM_ARGS], [...ossLaunch.clientViewChromiumArgs], "AV1 args must match OSS byte-for-byte")
    assert.deepEqual(CLIENT_VIEW_CHROMIUM_PREFERENCES, ossLaunch.clientViewChromiumPreferences, "AV1 preferences must match OSS byte-for-byte")
  }
})

async function resolveTestChromiumExecutable(): Promise<string | null> {
  const configured = process.env.CHARIOX_DESKTOP_CHROMIUM?.trim()
    || process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE?.trim()
    || undefined
  return findChromiumExecutable(configured)
}

test("startDesktopHost launches hardened Chromium with zero argv credentials and persists private profile & origin on close", async t => {
  const executablePath = await resolveTestChromiumExecutable()
  if (!executablePath) {
    t.skip("No local Chromium/Chrome executable found")
    return
  }
  const dataDir = await mkdtemp(join(tmpdir(), "desktop-durable-test-"))
  t.after(async () => { await rm(dataDir, { recursive: true, force: true }) })

  const host = await startDesktopHost({ webDistRoot: builtWebDist, dataDir, chromiumExecutablePath: executablePath, headless: true })
  const profileDir = host.browser.profileDir
  assert.ok(host.browser.pid > 0)
  assert.ok(host.loopback.port > 0)
  assert.equal(host.browser.persistentProfile, true)
  assert.equal(
    host.browser.args.some(arg => arg.includes(host.loopback.launchNonce) || arg.includes("nonce=")),
    false,
    "launched Chromium process args must never expose launch nonce or credential",
  )
  const dirStat = await stat(dataDir)
  assert.equal(dirStat.mode & 0o777, 0o700, "Desktop dataDir must be private 0o700")

  await host.close()
  // Durable profile and persisted port state survive quit for restart.
  const persistedPrefs = JSON.parse(await readFile(join(profileDir, "Default", "Preferences"), "utf8")) as Record<string, unknown>
  assert.deepEqual(persistedPrefs.dns_over_https, CLIENT_VIEW_CHROMIUM_PREFERENCES.dns_over_https)
  const persistedState = JSON.parse(await readFile(join(dataDir, "desktop-state.json"), "utf8")) as { port: number }
  assert.equal(persistedState.port, host.loopback.port)
})

test("launchRestrictedChromium rejects cleanly and deletes its ephemeral profile when the executable fails to spawn", async t => {
  const scratch = await mkdtemp(join(tmpdir(), "desktop-spawn-fail-"))
  t.after(async () => { await rm(scratch, { recursive: true, force: true }) })
  const badExecutable = join(scratch, "broken-launcher")
  // Executable bit set (passes X_OK), but missing interpreter shebang forces child_process.spawn to emit an async ENOENT error.
  await writeFile(badExecutable, "#!/nonexistent/chariox-missing-interpreter\n", { mode: 0o755 })

  const profilesParent = join(scratch, "profiles")
  await mkdir(profilesParent, { recursive: true })
  await assert.rejects(
    launchRestrictedChromium({
      launchBootstrap: { launchEndpoint: "http://127.0.0.1:4321/desktop/launch", launchNonce: "abc" },
      executablePath: badExecutable,
      profileBaseDir: profilesParent,
      headless: true,
    }),
    (error: NodeJS.ErrnoException) => error instanceof Error && (error.code === "EACCES" || error.code === "ENOEXEC" || error.code === "ENOENT"),
  )
  const remaining = await readdir(profilesParent)
  assert.deepEqual(remaining, [], "failed Chromium spawn must remove its ephemeral profile directory")
})

test("startDesktopHost enforces single-instance lockfile per dataDir and preserves desktop-state.json on port collision", async t => {
  const executablePath = await resolveTestChromiumExecutable()
  if (!executablePath) {
    t.skip("No local Chromium/Chrome executable found")
    return
  }
  const dataDir = await mkdtemp(join(tmpdir(), "desktop-single-instance-"))
  t.after(async () => { await rm(dataDir, { recursive: true, force: true }) })

  // 1. Overlapping launch against the same dataDir fails loudly via the exclusive 0o600 lockfile.
  const host = await startDesktopHost({ webDistRoot: builtWebDist, dataDir, chromiumExecutablePath: executablePath, headless: true })
  const savedPort = host.loopback.port
  const lockStat = await stat(join(dataDir, DESKTOP_LOCK_FILE))
  assert.equal(lockStat.mode & 0o777, 0o600, "desktop.lock must be owner-only 0o600")
  try {
    await assert.rejects(
      startDesktopHost({ webDistRoot: builtWebDist, dataDir, chromiumExecutablePath: executablePath, headless: true }),
      /already running/,
    )
  } finally {
    await host.close()
  }

  // Lock is released cleanly on close (without unlinking desktop.lock) while desktop-state.json preserves the enrolled port.
  const stateBeforeCollision = await readFile(join(dataDir, DESKTOP_STATE_FILE), "utf8")
  assert.equal((JSON.parse(stateBeforeCollision) as { port: number }).port, savedPort)

  // 2. Temporary port collision by another process fails loudly WITHOUT overwriting desktop-state.json!
  const occupant = createHttpServer((_req, res) => { res.end("occupied") })
  await new Promise<void>(resolveListen => occupant.listen(savedPort, "127.0.0.1", resolveListen))
  let occupantClosed = false
  const closeOccupant = async () => {
    if (occupantClosed) return
    occupantClosed = true
    occupant.closeAllConnections()
    await new Promise<void>(r => occupant.close(() => r()))
  }
  t.after(closeOccupant)
  assert.equal((occupant.address() as AddressInfo).port, savedPort)

  await assert.rejects(
    startDesktopHost({ webDistRoot: builtWebDist, dataDir, chromiumExecutablePath: executablePath, headless: true }),
    new RegExp(`127\\.0\\.0\\.1:${savedPort}.*${DESKTOP_STATE_FILE} was left unchanged`),
  )
  assert.equal(await readFile(join(dataDir, DESKTOP_STATE_FILE), "utf8"), stateBeforeCollision, "port collision must never overwrite desktop-state.json")

  // Once the port is freed, the kernel lock released cleanly after the failed start so Desktop starts again cleanly.
  await closeOccupant()
  const reopened = await startDesktopHost({ webDistRoot: builtWebDist, dataDir, chromiumExecutablePath: executablePath, headless: true })
  try {
    assert.equal(reopened.loopback.port, savedPort)
  } finally {
    await reopened.close()
  }
})

test("startDesktopHost closes its bound loopback listener and releases its OS lock when persisting desktop-state.json fails", async t => {
  const dataDir = await mkdtemp(join(tmpdir(), "desktop-state-write-fail-"))
  t.after(async () => { await rm(dataDir, { recursive: true, force: true }) })

  let boundPort = 0
  await assert.rejects(
    startDesktopHost(
      { webDistRoot: builtWebDist, dataDir, headless: true },
      {
        writeState: async (_statePath, state) => {
          boundPort = state.port
          throw Object.assign(new Error("simulated ENOSPC"), { code: "ENOSPC" })
        },
      },
    ),
    /simulated ENOSPC/,
  )

  assert.ok(boundPort > 0, "loopback server bound a port before state persistence failed")
  // Confirm the bound loopback listener was actually closed (TCP connect must fail with ECONNREFUSED).
  const connectError = await new Promise<NodeJS.ErrnoException | null>(resolveConnect => {
    const socket = createConnection({ host: "127.0.0.1", port: boundPort })
    socket.once("connect", () => { socket.destroy(); resolveConnect(null) })
    socket.once("error", error => resolveConnect(error as NodeJS.ErrnoException))
  })
  assert.equal(connectError?.code, "ECONNREFUSED", "state-file write failure must close the listening loopback HTTP server")

  // Confirm the OS lock was released so another starter can immediately acquire ownership.
  const executablePath = await resolveTestChromiumExecutable()
  if (executablePath) {
    const recovered = await startDesktopHost({ webDistRoot: builtWebDist, dataDir, chromiumExecutablePath: executablePath, headless: true })
    await recovered.close()
  }
})

test("buildDesktopShellChromiumArgs enforces MAP * ~NOTFOUND with explicit EXCLUDE entries when allowedRelayHosts are known", () => {
  assert.deepEqual(buildDesktopShellChromiumArgs(), DESKTOP_SHELL_CHROMIUM_ARGS)
  const scoped = buildDesktopShellChromiumArgs({ allowedRelayHosts: ["relay.chariox.test", "127.0.0.1"] })
  const resolverArg = scoped.find(arg => arg.startsWith("--host-resolver-rules="))
  assert.equal(
    resolverArg,
    "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1, EXCLUDE [::1], EXCLUDE relay.chariox.test",
  )
  assert.throws(
    () => buildDesktopShellChromiumArgs({ allowedRelayHosts: ["bad host, MAP * 1.2.3.4"] }),
    /Invalid Desktop allowed relay hostname/,
  )
})

test("concurrent crash recovery with both stale desktop.lock and legacy desktop.lock.reclaim serializes ownership to a single winner via OS kernel lock", async t => {
  const executablePath = await resolveTestChromiumExecutable()
  if (!executablePath) {
    t.skip("No local Chromium/Chrome executable found")
    return
  }
  const dataDir = await mkdtemp(join(tmpdir(), "desktop-stale-race-"))
  t.after(async () => { await rm(dataDir, { recursive: true, force: true }) })

  // Pre-seed BOTH a stale desktop.lock AND a stale legacy desktop.lock.reclaim with NO desktop-state.json
  // (simulating a SIGKILL crash during prior startup/recovery before the first port was saved).
  await writeFile(
    join(dataDir, DESKTOP_LOCK_FILE),
    `${JSON.stringify({ pid: 999_999_999, token: "crashed-owner-token" })}\n`,
    { mode: 0o600 },
  )
  await writeFile(
    join(dataDir, "desktop.lock.reclaim"),
    `${JSON.stringify({ pid: 999_999_998, token: "crashed-reclaim-token" })}\n`,
    { mode: 0o600 },
  )

  const results = await Promise.allSettled([
    startDesktopHost({ webDistRoot: builtWebDist, dataDir, chromiumExecutablePath: executablePath, headless: true }),
    startDesktopHost({ webDistRoot: builtWebDist, dataDir, chromiumExecutablePath: executablePath, headless: true }),
  ])

  const fulfilled = results.filter(
    (r): r is PromiseFulfilledResult<Awaited<ReturnType<typeof startDesktopHost>>> => r.status === "fulfilled",
  )
  const rejected = results.filter((r): r is PromiseRejectedResult => r.status === "rejected")

  try {
    assert.equal(fulfilled.length, 1, `expected exactly 1 winner during concurrent stale-lock recovery, got ${fulfilled.length}`)
    assert.equal(rejected.length, 1, `expected exactly 1 loser during concurrent stale-lock recovery, got ${rejected.length}`)
    assert.match(String(rejected[0]!.reason), /already running|already starting/)

    const winner = fulfilled[0]!.value
    const lockRecord = JSON.parse(await readFile(join(dataDir, DESKTOP_LOCK_FILE), "utf8")) as { pid: number }
    assert.equal(lockRecord.pid, process.pid, "live OS-locked desktop.lock must belong to the surviving winner")

    const persistedState = JSON.parse(await readFile(join(dataDir, DESKTOP_STATE_FILE), "utf8")) as { port: number }
    assert.equal(persistedState.port, winner.loopback.port, "desktop-state.json must match the sole surviving winner's origin port")

    // A third concurrent start while the winner is still running must also fail loudly without clobbering ownership.
    await assert.rejects(
      startDesktopHost({ webDistRoot: builtWebDist, dataDir, chromiumExecutablePath: executablePath, headless: true }),
      /already running/,
    )
  } finally {
    for (const item of fulfilled) {
      await item.value.close().catch(() => undefined)
    }
  }
})

test("two-process OS kernel lock blocks a second Desktop process while alive and auto-releases immediately on SIGKILL", async t => {
  const dataDir = await mkdtemp(join(tmpdir(), "desktop-xproc-lock-"))
  const binDir = await mkdtemp(join(tmpdir(), "desktop-xproc-bin-"))
  const dummyChromium = join(binDir, "dummy-chromium.sh")
  await writeFile(dummyChromium, "#!/bin/sh\nexec sleep 60\n", { mode: 0o755 })
  await chmod(dummyChromium, 0o755)

  const desktopHostUrl = new URL("./desktop-host.js", import.meta.url).href
  const childScript = `
    import { startDesktopHost } from ${JSON.stringify(desktopHostUrl)};
    const host = await startDesktopHost({
      webDistRoot: ${JSON.stringify(builtWebDist)},
      dataDir: ${JSON.stringify(dataDir)},
      chromiumExecutablePath: ${JSON.stringify(dummyChromium)},
      headless: true,
    });
    process.stdout.write("LOCKED:" + host.loopback.port + ":" + host.browser.pid + "\\n");
    setInterval(() => {}, 60_000);
  `

  const child = spawn(process.execPath, ["--input-type=module", "-e", childScript], {
    stdio: ["ignore", "pipe", "pipe"],
  })
  let childBrowserPid: number | null = null
  t.after(async () => {
    if (child.exitCode === null && child.signalCode === null && child.pid) {
      try { process.kill(child.pid, "SIGKILL") } catch { /* already exited */ }
    }
    if (childBrowserPid !== null) {
      try { process.kill(childBrowserPid, "SIGKILL") } catch { /* already exited */ }
    }
    await rm(dataDir, { recursive: true, force: true })
    await rm(binDir, { recursive: true, force: true })
  })

  const lockedInfo = await new Promise<{ port: number; browserPid: number }>((resolveReady, rejectReady) => {
    let stdout = ""
    let stderr = ""
    const timer = setTimeout(() => {
      rejectReady(new Error(`Timed out waiting for child Desktop lock (stdout=${stdout}, stderr=${stderr})`))
    }, 10_000)
    child.stdout!.on("data", chunk => {
      stdout += String(chunk)
      const match = /^LOCKED:(\d+):(\d+)$/m.exec(stdout)
      if (match) {
        clearTimeout(timer)
        resolveReady({ port: Number(match[1]), browserPid: Number(match[2]) })
      }
    })
    child.stderr!.on("data", chunk => { stderr += String(chunk) })
    child.once("exit", (code, signal) => {
      clearTimeout(timer)
      rejectReady(new Error(`Child exited early (code=${code}, signal=${signal}, stderr=${stderr})`))
    })
  })
  childBrowserPid = lockedInfo.browserPid

  // (a) While the child OS process holds the OS kernel lock (Darwin O_EXLOCK / Linux abstract socket),
  //     a separate process (`startDesktopHost` in parent) MUST fail closed via the kernel lock!
  await assert.rejects(
    startDesktopHost({
      webDistRoot: builtWebDist,
      dataDir,
      chromiumExecutablePath: dummyChromium,
      headless: true,
    }),
    /already running/i,
    "parent process must be rejected by the OS kernel lock while child process holds it",
  )

  // (b) Abruptly SIGKILL the child process (no cleanup hooks run!) -> OS kernel automatically releases the lock!
  const childExited = new Promise<void>(resolveExit => {
    child.once("exit", () => resolveExit())
  })
  assert.ok(child.pid)
  process.kill(child.pid, "SIGKILL")
  await childExited
  try { process.kill(lockedInfo.browserPid, "SIGKILL") } catch { /* already exited */ }
  childBrowserPid = null

  // Immediately start Desktop in the parent process on the exact same dataDir (reusing the persisted port!).
  const recovered = await startDesktopHost({
    webDistRoot: builtWebDist,
    dataDir,
    chromiumExecutablePath: dummyChromium,
    headless: true,
  })
  try {
    assert.equal(recovered.loopback.port, lockedInfo.port, "recovered Desktop must preserve and rebind the persisted origin port")
    const lockRecord = JSON.parse(await readFile(join(dataDir, DESKTOP_LOCK_FILE), "utf8")) as { pid: number }
    assert.equal(lockRecord.pid, process.pid)
    const persisted = JSON.parse(await readFile(join(dataDir, DESKTOP_STATE_FILE), "utf8")) as { port: number }
    assert.equal(persisted.port, lockedInfo.port)
  } finally {
    await recovered.close()
  }
})

test("reclaimOrphanedChromium terminates a surviving child browser left behind by a SIGKILLed Desktop host before starting a new window", async t => {
  const dataDir = await mkdtemp(join(tmpdir(), "desktop-orphan-browser-"))
  let childBrowserPid: number | null = null
  const childHostModuleUrl = pathToFileURL(fileURLToPath(new URL("./desktop-host.js", import.meta.url))).href

  const dummyChromium = join(dataDir, "dummy-browser.sh")
  await writeFile(dummyChromium, "#!/bin/sh\nsleep 120\n", { mode: 0o700 })
  await chmod(dummyChromium, 0o700)

  const childScript = `
    import { startDesktopHost } from ${JSON.stringify(childHostModuleUrl)};
    const host = await startDesktopHost({
      webDistRoot: ${JSON.stringify(builtWebDist)},
      dataDir: ${JSON.stringify(dataDir)},
      chromiumExecutablePath: ${JSON.stringify(dummyChromium)},
      headless: true,
    });
    console.log("READY:" + host.loopback.port + ":" + host.browser.pid);
    await new Promise(() => {});
  `
  const child = spawn(process.execPath, ["--input-type=module", "-e", childScript], {
    stdio: ["ignore", "pipe", "pipe"],
  })
  t.after(async () => {
    if (child.exitCode === null && child.signalCode === null && child.pid) {
      try { process.kill(child.pid, "SIGKILL") } catch { /* exited */ }
    }
    if (childBrowserPid) {
      try { process.kill(childBrowserPid, "SIGKILL") } catch { /* exited */ }
    }
    await rm(dataDir, { recursive: true, force: true })
  })

  const started = await new Promise<{ readonly port: number; readonly browserPid: number }>((resolveReady, rejectReady) => {
    let stdout = ""
    let stderr = ""
    const timer = setTimeout(() => rejectReady(new Error(`Timed out waiting for child host: ${stderr}`)), 10_000)
    child.stdout!.on("data", chunk => {
      stdout += String(chunk)
      const match = /^READY:(\d+):(\d+)$/m.exec(stdout)
      if (match) {
        clearTimeout(timer)
        resolveReady({ port: Number(match[1]), browserPid: Number(match[2]) })
      }
    })
    child.stderr!.on("data", chunk => { stderr += String(chunk) })
    child.once("exit", (code, signal) => {
      clearTimeout(timer)
      rejectReady(new Error(`Child exited early (code=${code}, signal=${signal}, stderr=${stderr})`))
    })
  })
  childBrowserPid = started.browserPid

  // Verify `desktop-chromium.pid` recorded the spawned browser PID.
  const recordedBefore = JSON.parse(await readFile(join(dataDir, DESKTOP_CHROMIUM_PID_FILE), "utf8")) as { pid: number }
  assert.equal(recordedBefore.pid, started.browserPid)

  // Crash the Desktop host with SIGKILL WITHOUT killing its child browser — the browser outlives the host!
  const hostExited = new Promise<void>(resolveExit => { child.once("exit", () => resolveExit()) })
  process.kill(child.pid!, "SIGKILL")
  await hostExited

  // Confirm the orphaned browser child is still alive right after the host crash.
  assert.doesNotThrow(() => process.kill(started.browserPid, 0), "orphaned browser process should still be alive immediately after SIGKILLing Desktop host")

  // Starting Desktop again must reclaim the orphaned browser by exact PID+start-time+profileDir and launch a fresh browser!
  const recovered = await startDesktopHost({
    webDistRoot: builtWebDist,
    dataDir,
    chromiumExecutablePath: dummyChromium,
    headless: true,
  })
  try {
    // The old orphaned browser PID must now be dead.
    let oldStillAlive = true
    try { process.kill(started.browserPid, 0) } catch { oldStillAlive = false }
    assert.equal(oldStillAlive, false, "startDesktopHost must terminate the orphaned Chromium process from the crashed host")
    childBrowserPid = null
    assert.notEqual(recovered.browser.pid, started.browserPid)
    assert.equal(recovered.loopback.port, started.port)
  } finally {
    await recovered.close()
  }

  // Clean close must remove desktop-chromium.pid.
  let pidFileExists = true
  try { await stat(join(dataDir, DESKTOP_CHROMIUM_PID_FILE)) } catch { pidFileExists = false }
  assert.equal(pidFileExists, false, "clean Desktop close must remove desktop-chromium.pid")
})

test("readOrCreateLockSalt persists a private 0o600 16-byte hex salt identically across concurrent starters and restarts", async t => {
  const dataDir = await mkdtemp(join(tmpdir(), "desktop-lock-salt-"))
  t.after(async () => { await rm(dataDir, { recursive: true, force: true }) })

  const [a, b, c] = await Promise.all([
    readOrCreateLockSalt(dataDir),
    readOrCreateLockSalt(dataDir),
    readOrCreateLockSalt(dataDir),
  ])
  assert.match(a, /^[0-9a-f]{32}$/)
  assert.equal(a, b)
  assert.equal(a, c)
  const again = await readOrCreateLockSalt(dataDir)
  assert.equal(again, a)
  const fileStat = await stat(join(dataDir, DESKTOP_LOCK_SALT_FILE))
  assert.equal(fileStat.mode & 0o777, 0o600, "desktop-lock.salt must be mode 0o600")
})

test("loopback server does not attest av1-restricted-chromium when launched in desktop-shell mode for remote relays", async t => {
  const loopback = await startDesktopLoopbackServer({ webDistRoot: builtWebDist, containment: "desktop-shell" })
  t.after(async () => { await loopback.close() })

  assert.equal(loopback.attestation.containment, "desktop-shell")
  const launched = await rawHttp({
    port: loopback.port,
    method: "POST",
    path: DESKTOP_LAUNCH_PATH,
    headers: { Host: loopback.host, Origin: "null", "Content-Type": "application/x-www-form-urlencoded" },
    body: `nonce=${encodeURIComponent(loopback.launchNonce)}`,
  })
  assert.equal(launched.status, 200)
  const setCookie = launched.headers["set-cookie"]
  const cookieHeader = String(Array.isArray(setCookie) ? setCookie[0] : (setCookie ?? "")).split(";")[0]!
  const terminalDoc = await rawHttp({
    port: loopback.port,
    method: "GET",
    path: loopback.terminalPath,
    headers: { Host: loopback.host, Cookie: cookieHeader },
  })
  assert.equal(terminalDoc.status, 200)
  assert.match(terminalDoc.body, /"containment":"desktop-shell"/)
  assert.doesNotMatch(terminalDoc.body, /"containment":"av1-restricted-chromium"/)
})

test("relay bridge requires Desktop session cookie, exact Host/Origin, wss:// remote target, and chariox-relay subprotocol without leaking cookies", async t => {
  let receivedUpgradeHeaders = ""
  const upstreamServer = createHttpServer()
  upstreamServer.on("upgrade", (req, socket) => {
    receivedUpgradeHeaders = `${req.url}\n${JSON.stringify(req.headers)}`
    const key = String(req.headers["sec-websocket-key"] ?? "")
    const accept = Buffer.from(key).toString("base64")
    socket.end(
      `HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\nSec-WebSocket-Protocol: chariox-relay-binary-v98\r\n\r\n`,
    )
  })
  await new Promise<void>(resolveListen => upstreamServer.listen(0, "127.0.0.1", resolveListen))
  t.after(() => new Promise<void>(resolveClose => upstreamServer.close(() => resolveClose())))
  const upstreamPort = (upstreamServer.address() as AddressInfo).port

  const bridgedTargets: string[] = []
  const loopback = await startDesktopLoopbackServer({
    webDistRoot: builtWebDist,
    connectRelayBridgeSocket: target => {
      bridgedTargets.push(target.href)
      return createConnection({ host: "127.0.0.1", port: upstreamPort })
    },
  })
  t.after(async () => { await loopback.close() })

  const launched = await rawHttp({
    port: loopback.port,
    method: "POST",
    path: DESKTOP_LAUNCH_PATH,
    headers: { Host: loopback.host, Origin: "null", "Content-Type": "application/x-www-form-urlencoded" },
    body: `nonce=${encodeURIComponent(loopback.launchNonce)}`,
  })
  assert.equal(launched.status, 200)
  const setCookie = launched.headers["set-cookie"]
  const cookieHeader = String(Array.isArray(setCookie) ? setCookie[0] : (setCookie ?? "")).split(";")[0]!

  const sendUpgrade = (path: string, headers: Record<string, string>): Promise<string> =>
    new Promise((resolveResp, rejectResp) => {
      const sock = createConnection({ host: "127.0.0.1", port: loopback.port })
      let buf = ""
      sock.once("error", rejectResp)
      sock.on("data", chunk => {
        buf += chunk.toString("utf8")
        if (buf.includes("\r\n\r\n")) {
          sock.destroy()
          resolveResp(buf)
        }
      })
      const lines = [
        `GET ${path} HTTP/1.1`,
        ...Object.entries(headers).map(([k, v]) => `${k}: ${v}`),
        "Upgrade: websocket",
        "Connection: Upgrade",
        "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==",
        "Sec-WebSocket-Version: 13",
        "",
        "",
      ].join("\r\n")
      sock.write(lines)
    })

  const validTarget = encodeURIComponent("wss://remote-relay.chariox.test/v1/relay?chariox_transport=chunks-v2")
  const validPath = `${loopback.relayBridgePath}?target=${validTarget}`

  // Reject missing cookie, null/foreign Origin, non-wss target, loopback target, and non-relay subprotocol.
  assert.match(await sendUpgrade(validPath, { Host: loopback.host, Origin: loopback.origin, "Sec-WebSocket-Protocol": "chariox-relay-binary-v98" }), /^HTTP\/1\.1 403 /)
  assert.match(await sendUpgrade(validPath, { Host: loopback.host, Origin: "null", Cookie: cookieHeader, "Sec-WebSocket-Protocol": "chariox-relay-binary-v98" }), /^HTTP\/1\.1 403 /)
  assert.match(await sendUpgrade(`${loopback.relayBridgePath}?target=${encodeURIComponent("ws://remote-relay.chariox.test/ws")}`, { Host: loopback.host, Origin: loopback.origin, Cookie: cookieHeader, "Sec-WebSocket-Protocol": "chariox-relay-binary-v98" }), /^HTTP\/1\.1 400 /)
  assert.match(await sendUpgrade(`${loopback.relayBridgePath}?target=${encodeURIComponent("wss://127.0.0.1:443/ws")}`, { Host: loopback.host, Origin: loopback.origin, Cookie: cookieHeader, "Sec-WebSocket-Protocol": "chariox-relay-binary-v98" }), /^HTTP\/1\.1 400 /)
  assert.match(await sendUpgrade(validPath, { Host: loopback.host, Origin: loopback.origin, Cookie: cookieHeader, "Sec-WebSocket-Protocol": "evil-proto" }), /^HTTP\/1\.1 403 /)
  assert.deepEqual(bridgedTargets, [])

  // Valid authenticated Desktop upgrade tunnels to remote wss:// relay without forwarding Desktop cookie.
  const ok = await sendUpgrade(validPath, {
    Host: loopback.host,
    Origin: loopback.origin,
    Cookie: cookieHeader,
    "Sec-WebSocket-Protocol": "chariox-relay-binary-v98, chariox-relay-binary-v96",
  })
  assert.match(ok, /^HTTP\/1\.1 101 Switching Protocols/)
  assert.deepEqual(bridgedTargets, ["wss://remote-relay.chariox.test/v1/relay?chariox_transport=chunks-v2"])
  assert.match(receivedUpgradeHeaders, /\/v1\/relay\?chariox_transport=chunks-v2/)
  assert.equal(receivedUpgradeHeaders.includes(loopback.sessionCookieName), false, "Desktop session cookie must never leak to remote relay")
})

test("Desktop shell document CSP permits Mirror2 blob webfonts, PDF blob frames, and blob/data media while keeping remote frames and App View HOST_CSP locked", async t => {
  const server = await startDesktopLoopbackServer({ webDistRoot: builtWebDist, launchNonce: "csp-parity-nonce" })
  t.after(async () => { await server.close() })

  const launch = await rawHttp({
    port: server.port,
    path: DESKTOP_LAUNCH_PATH,
    method: "POST",
    headers: { Host: server.host, Origin: "null", "Content-Type": "application/x-www-form-urlencoded" },
    body: "nonce=csp-parity-nonce",
  })
  assert.equal(launch.status, 200)
  const setCookie = Array.isArray(launch.headers["set-cookie"]) ? launch.headers["set-cookie"][0] : launch.headers["set-cookie"]
  assert.ok(setCookie)
  const sessionCookie = setCookie.split(";")[0]!

  const terminalDoc = await rawHttp({
    port: server.port,
    path: server.terminalPath,
    headers: { Host: server.host, Origin: server.origin, Cookie: sessionCookie },
  })
  assert.equal(terminalDoc.status, 200)
  const csp = String(terminalDoc.headers["content-security-policy"] ?? "")
  assert.match(csp, /(?:^|;\s*)font-src 'self' data: blob:(?:;|$)/, "Mirror2 kernel browser feed webfonts require font-src blob:")
  assert.match(csp, /(?:^|;\s*)media-src 'self' blob: data:(?:;|$)/, "Desktop shell audio/media playback requires media-src blob: data:")
  assert.match(csp, /(?:^|;\s*)frame-src 'self' blob:(?:;|$)/, "Files PDF viewer requires frame-src 'self' blob:")
  assert.doesNotMatch(csp, /frame-src[^;]*(?:https?:|\*|data:)/, "Desktop shell frame-src must never permit remote or data: frames")
  assert.match(csp, /(?:^|;\s*)object-src 'none'(?:;|$)/)
  assert.match(csp, /(?:^|;\s*)frame-ancestors 'none'(?:;|$)/)

  // Untrusted App View host retains its strict build-owned HOST_CSP unchanged.
  const appHost = await rawHttp({
    port: server.port,
    path: APP_VIEW_HOST_PATH,
    headers: { Host: server.host, Cookie: sessionCookie },
  })
  assert.equal(appHost.status, 200)
  const hostCsp = String(appHost.headers["content-security-policy"] ?? "")
  assert.match(hostCsp, /default-src 'none'/)
  assert.match(hostCsp, /connect-src 'none'/)
  assert.doesNotMatch(hostCsp, /frame-src[^;]*blob:/)
})

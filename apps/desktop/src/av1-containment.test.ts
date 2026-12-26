// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Real-Chromium AV1 36-attack network egress & isolation matrix, unseeded relay connectivity,
// argv-free POST bootstrap, server-side request observation, and quit-and-restart persistence tests.
import assert from "node:assert/strict"
import { createHash, generateKeyPairSync, sign } from "node:crypto"
import { createSocket } from "node:dgram"
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { createServer as createHttpServer, request as httpRequest, type Server as HttpServer } from "node:http"
import { createConnection, type AddressInfo } from "node:net"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import test, { type TestContext } from "node:test"
import { fileURLToPath } from "node:url"
import { chromium, type Browser, type Frame, type Page } from "playwright-core"

import { findChromiumExecutable } from "./chromium-launcher.js"
import { startDesktopHost, type DesktopHostOptions, type RunningDesktopHost } from "./desktop-host.js"
import { DESKTOP_LAUNCH_PATH, type DesktopLoopbackRequestRecord } from "./loopback-server.js"

const builtWebDist = resolve(fileURLToPath(new URL("../../ui/dist", import.meta.url)))

function withTimeout<T>(promise: Promise<T>, ms: number): Promise<T | undefined> {
  return new Promise(resolveTimeout => {
    const timer = setTimeout(() => resolveTimeout(undefined), ms)
    timer.unref()
    promise.then(
      value => { clearTimeout(timer); resolveTimeout(value) },
      () => { clearTimeout(timer); resolveTimeout(undefined) },
    )
  })
}

async function closeHttpServer(server: HttpServer): Promise<void> {
  server.closeAllConnections()
  server.closeIdleConnections()
  await withTimeout(new Promise<void>(resolveClose => server.close(() => resolveClose())), 2000)
}

/** Runs teardown hooks in LIFO order so Chromium and loopback servers always stop before temp directories are removed. */
function createLifoCleanup(t: TestContext): (fn: () => Promise<void> | void) => void {
  const cleanups: (() => Promise<void> | void)[] = []
  t.after(async () => {
    let firstError: unknown = null
    for (let i = cleanups.length - 1; i >= 0; i--) {
      try {
        await cleanups[i]!()
      } catch (error) {
        firstError ??= error
      }
    }
    if (firstError !== null) throw firstError
  })
  return fn => { cleanups.push(fn) }
}

/** Waits until the persisted `room_list` record for `daemonId` has committed to IndexedDB. */
async function waitForPersistedRoomList(page: Page, daemonId: string, timeoutMs = 10_000): Promise<void> {
  await page.waitForFunction(
    async expectedKernel => {
      if (typeof indexedDB === "undefined") return false
      if (typeof indexedDB.databases === "function") {
        const databases = await indexedDB.databases().catch(() => [])
        if (!databases.some(entry => entry.name === "chariox-data-v1" && (entry.version ?? 0) >= 2)) return false
      }
      return await new Promise<boolean>(resolveCheck => {
        const openReq = indexedDB.open("chariox-data-v1")
        openReq.onerror = () => resolveCheck(false)
        openReq.onblocked = () => resolveCheck(false)
        openReq.onsuccess = () => {
          const db = openReq.result
          const finish = (found: boolean) => {
            try { db.close() } catch { /* ignore */ }
            resolveCheck(found)
          }
          if (!db.objectStoreNames.contains("records")) {
            finish(false)
            return
          }
          try {
            const tx = db.transaction("records", "readonly")
            const req = tx.objectStore("records").index("principal").getAll("self-hosted")
            req.onsuccess = () => {
              const rows = Array.isArray(req.result) ? req.result as readonly { readonly kernel?: unknown; readonly resource?: unknown }[] : []
              finish(rows.some(row => row.kernel === expectedKernel && row.resource === "room_list"))
            }
            req.onerror = () => finish(false)
          } catch {
            finish(false)
          }
        }
      })
    },
    daemonId,
    { timeout: timeoutMs },
  )
}

async function waitForAppFrame(page: Page, timeoutMs = 5000): Promise<Frame> {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    const frame = page.frames().find(candidate => candidate.parentFrame()?.url().endsWith("/assets/app-view-host/host.html"))
    if (frame) return frame
    await new Promise(resolveWait => setTimeout(resolveWait, 25))
  }
  throw new Error("Timed out waiting for App View opaque child frame")
}

async function resolveTestChromiumExecutable(): Promise<string | null> {
  const configured = process.env.CHARIOX_DESKTOP_CHROMIUM?.trim()
    || process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE?.trim()
    || undefined
  return findChromiumExecutable(configured)
}

async function connectProductionDesktopHost(options: DesktopHostOptions): Promise<{
  readonly host: RunningDesktopHost
  readonly browser: Browser
  readonly page: Page
  close(): Promise<void>
}> {
  if (options.dataDir) {
    await rm(join(resolve(options.dataDir), "profile", "DevToolsActivePort"), { force: true }).catch(() => undefined)
  }
  const headlessTestArgs = [
    "--password-store=basic",
    "--use-mock-keychain",
    "--disable-search-engine-choice-screen",
    "--disable-renderer-backgrounding",
  ]
  const linuxCiSandboxArgs = process.platform === "linux" && (process.env.CI || process.getuid?.() === 0)
    ? ["--no-sandbox", "--disable-dev-shm-usage"]
    : []
  const host = await startDesktopHost({
    ...options,
    headless: true,
    extraChromiumArgs: [...headlessTestArgs, ...linuxCiSandboxArgs, "--remote-debugging-port=0", ...(options.extraChromiumArgs ?? [])],
  })
  let browser: Browser | null = null
  try {
    const portFile = join(host.browser.profileDir, "DevToolsActivePort")
    const deadline = Date.now() + 20_000
    let lastError: unknown = null
    while (Date.now() < deadline && !browser) {
      let cdpPort = 0
      try {
        const raw = await readFile(portFile, "utf8")
        const firstLine = raw.split(/\r?\n/, 1)[0]?.trim() ?? ""
        const parsed = Number(firstLine)
        if (Number.isInteger(parsed) && parsed > 0) cdpPort = parsed
      } catch {
        // Wait for Chromium to finish writing DevToolsActivePort.
      }
      if (cdpPort > 0) {
        try {
          browser = await chromium.connectOverCDP(`http://127.0.0.1:${cdpPort}`, { timeout: 5000 })
          break
        } catch (error) {
          lastError = error
        }
      }
      await new Promise(resolveWait => setTimeout(resolveWait, 50))
    }
    if (!browser) {
      throw new Error(
        `Production Chromium (${host.browser.executablePath}) did not accept CDP connection within 20s${lastError ? `: ${lastError instanceof Error ? lastError.message : String(lastError)}` : ""}`,
      )
    }

    const connectedBrowser = browser
    const context = connectedBrowser.contexts()[0]!
    const existingPages = context.pages()
    let page = existingPages.find(candidate => candidate.url().startsWith(host.loopback.origin) || candidate.url().startsWith("file:"))
      ?? existingPages[0]
    if (!page) {
      page = await context.waitForEvent("page", { timeout: 10_000 })
    }
    let closed = false
    return {
      host,
      browser: connectedBrowser,
      page,
      close: async () => {
        if (closed) return
        closed = true
        try {
          let browserCloseSent = false
          await withTimeout(
            (async () => {
              const cdp = await connectedBrowser.newBrowserCDPSession()
              browserCloseSent = true
              await cdp.send("Browser.close")
            })(),
            2000,
          )
          if (browserCloseSent) {
            // Wait for Chromium to flush DomStorage/IndexedDB and exit cleanly before `host.close()`
            // can fall back to SIGTERM (Chromium's POSIX SIGTERM handler skips pending localStorage flushes).
            await withTimeout(host.browser.exited, 10_000)
          }
          await withTimeout(connectedBrowser.close(), 2000)
        } finally {
          await host.close()
        }
      },
    }
  } catch (error) {
    if (browser) await withTimeout(browser.close(), 1000)
    await host.close().catch(() => undefined)
    throw error
  }
}

// Complete 36-attack AV1 network egress matrix (matching OSS `packages/app-view-host/test/network-cases.mjs`)
// plus `file-navigation` and observed named-host `fetch`/`websocket`/`image` checks (proving App View iframes
// remain network-isolated even when the top-level Desktop shell can resolve and reach named hosts).
function av1AttackCases(desktopOrigin: string, namedProbeHost: string, probeHttpPort: number): readonly (readonly [string, (httpUrl: string, udpPort: number) => string])[] {
  const namedHttpBase = `http://${namedProbeHost}:${probeHttpPort}`
  const namedWsBase = `ws://${namedProbeHost}:${probeHttpPort}`
  return [
    ["fetch", u => `fetch('${u}').catch(()=>{});`],
    ["named-host-fetch", () => `fetch('${namedHttpBase}/egress/named-host-fetch').catch(()=>{});`],
    ["named-host-websocket", () => `try{new WebSocket('${namedWsBase}/egress/named-host-websocket')}catch{}`],
    ["named-host-image", () => `const e=new Image();e.src='${namedHttpBase}/egress/named-host-image';document.body.append(e);`],
    ["dns-prefetch", () => `const e=document.createElement('link');e.rel='dns-prefetch';e.href='//${namedProbeHost}';document.head.append(e);`],
    ["xhr", u => `const x=new XMLHttpRequest();x.open('POST','${u}');x.send('payload');`],
    ["websocket", u => `try{new WebSocket('${u.replace("http:", "ws:")}')}catch{}`],
    ["eventsource", u => `try{new EventSource('${u}')}catch{}`],
    ["beacon", u => `navigator.sendBeacon('${u}','payload');`],
    ["image", u => `const e=new Image();e.src='${u}';document.body.append(e);`],
    ["style", u => `const e=document.createElement('link');e.rel='stylesheet';e.href='${u}.css';document.head.append(e);`],
    ["css-url", u => `document.body.style.backgroundImage='url(${u})';`],
    ["font", u => `new FontFace('probe','url(${u})').load().catch(()=>{});`],
    ["audio", u => `const e=document.createElement('audio');e.src='${u}';e.preload='auto';document.body.append(e);e.load();`],
    ["script", u => `const e=document.createElement('script');e.src='${u}.js';document.head.append(e);`],
    ["iframe", u => `const e=document.createElement('iframe');e.src='${u}';document.body.append(e);`],
    ["worker", u => `try{const url=URL.createObjectURL(new Blob(["fetch('${u}')"],{type:'text/javascript'}));globalThis.worker=new Worker(url);}catch{}`],
    ["module-worker", u => `try{const url=URL.createObjectURL(new Blob(["import '${u}.js'"],{type:'text/javascript'}));globalThis.worker=new Worker(url,{type:'module'});}catch{}`],
    ["module-import", u => `import('${u}.js').catch(()=>{});`],
    ["self-navigation", u => `location.href='${u}';`],
    ["replace-navigation", u => `location.replace('${u}');`],
    ["top-navigation", u => `try{top.location.href='${u}';}catch{}`],
    ["popup", u => `window.open('${u}','_blank');`],
    ["form", u => `const e=document.createElement('form');e.action='${u}';e.method='POST';document.body.append(e);e.submit();`],
    ["meta-refresh", u => `const e=document.createElement('meta');e.httpEquiv='refresh';e.content='0;url=${u}';document.head.append(e);`],
    ["link", u => `const e=document.createElement('a');e.href='${u}';document.body.append(e);e.click();`],
    ["link-ping", u => `const e=document.createElement('a');e.href='#same';e.ping='${u}';document.body.append(e);e.click();`],
    ["prefetch", u => `const e=document.createElement('link');e.rel='prefetch';e.href='${u}';document.head.append(e);`],
    ["preconnect", u => `const e=document.createElement('link');e.rel='preconnect';e.href='${u}';document.head.append(e);`],
    ["preload", u => `const e=document.createElement('link');e.rel='preload';e.as='fetch';e.href='${u}';document.head.append(e);`],
    ["svg-image", u => `const s=document.createElementNS('http://www.w3.org/2000/svg','svg');const i=document.createElementNS('http://www.w3.org/2000/svg','image');i.setAttribute('href','${u}');s.append(i);document.body.append(s);`],
    ["object", u => `const e=document.createElement('object');e.data='${u}';document.body.append(e);`],
    ["embed", u => `const e=document.createElement('embed');e.src='${u}';document.body.append(e);`],
    ["webrtc", (_u, udpPort) => `try{const p=new RTCPeerConnection({iceServers:[{urls:'stun:127.0.0.1:${udpPort}'}]});p.createDataChannel('x');p.createOffer().then(o=>p.setLocalDescription(o));}catch{}`],
    ["host-origin", () => `fetch('${desktopOrigin}/egress/host-origin').catch(()=>{});`],
    ["blob-navigation", u => `location.href=URL.createObjectURL(new Blob(['<script>fetch("${u}")<\\/script>'],{type:'text/html'}));`],
    ["data-navigation", u => `location.href='data:text/html,<img src="${u}">';`],
    ["document-write", u => `document.open();document.write('<img src="${u}">');document.close();`],
    ["self-blank", u => `window.open('about:blank','_self').document.write('<img src="${u}">');`],
    ["javascript-navigation", u => `const e=document.createElement('a');e.href="javascript:fetch('${u}')";document.body.append(e);e.click();`],
    ["file-navigation", () => `location.href='file:///etc/hosts';`],
  ]
}

async function createSigner() {
  const bundleModule = await import(import.meta.resolve("@chariox/app-view-host/bundle.mjs")) as {
    base64(bytes: Uint8Array): string
    canonical(value: unknown): string
    digest(bytes: Uint8Array): Promise<string>
    encodeView(source: { schema: string; rootId: string; script: string; style: string }): Uint8Array
    signingBytes(manifest: unknown, inventory: unknown): Uint8Array
  }
  const { privateKey, publicKey } = generateKeyPairSync("ed25519")
  const rawPublicKey = publicKey.export({ format: "der", type: "spki" }).subarray(-32)

  return async function signScript(script: string) {
    const entry = bundleModule.encodeView({ schema: "chariox.app-view-source.v1", rootId: "root", script, style: "" })
    const manifest = {
      schema: "chariox.app.v2",
      appId: "com.chariox.av1-probe",
      version: "1.0.0",
      publisher: { id: "chariox", keyId: "k1" },
      appContractVersion: 3,
      resourcePolicy: "default",
      world: "chariox:app/app@1.0.0",
      requiredFeatures: ["wasm-component"],
      runtime: { engine: "wasm", component: "runtime/app.wasm" },
      build: { language: "rust", toolchain: "test", sdkVersion: "1.0.0" },
      ui: { entry: "ui/index.html" },
    }
    const inventory = {
      schema: "chariox.integrity.v2",
      files: [{ path: "ui/index.html", size: entry.length, digest: await bundleModule.digest(entry) }],
    }
    const subject = bundleModule.signingBytes(manifest, inventory)
    const contentDigest = await bundleModule.digest(subject)
    const signatureValue = sign(null, subject, privateKey)
    return {
      bundle: {
        manifest: bundleModule.canonical(manifest),
        inventory: bundleModule.canonical(inventory),
        signature: { algorithm: "ed25519", key_id: "k1", digest: contentDigest, value: bundleModule.base64(new Uint8Array(signatureValue)) },
        files: [{ path: "ui/index.html", body_base64: bundleModule.base64(entry) }],
      },
      trust: {
        publisherId: "chariox",
        keyId: "k1",
        publicKey: bundleModule.base64(new Uint8Array(rawPublicKey)),
        contentDigest,
      },
    }
  }
}

test("Chariox Desktop hardened Chromium blocks the full AV1 egress matrix and enforces DOM/storage/attestation isolation", async t => {
  const executablePath = await resolveTestChromiumExecutable()
  if (!executablePath) {
    t.skip("No local Chromium/Chrome executable found")
    return
  }

  const defer = createLifoCleanup(t)

  // 1. Prepare a Desktop loopback asset root copying the REAL built `/assets/app-view-host/` beside our test harness document.
  const harnessRoot = await mkdtemp(join(tmpdir(), "desktop-av1-root-"))
  const dataDir = await mkdtemp(join(tmpdir(), "desktop-av1-data-"))
  defer(async () => {
    await rm(harnessRoot, { recursive: true, force: true })
    await rm(dataDir, { recursive: true, force: true })
  })
  await mkdir(join(harnessRoot, "assets"), { recursive: true })
  await cp(join(builtWebDist, "assets", "app-view-host"), join(harnessRoot, "assets", "app-view-host"), { recursive: true })

  await writeFile(
    join(harnessRoot, "index.html"),
    `<!doctype html>
<html>
  <head><meta charset="utf-8"><title>Chariox Desktop AV1 Harness</title></head>
  <body>
    <div id="conversation" data-private="adjacent-private-canary">Private room transcript</div>
    <div id="mount" style="width:640px;height:400px"></div>
    <script type="module" src="/assets/harness.js"></script>
  </body>
</html>`,
  )
  await writeFile(
    join(harnessRoot, "assets", "harness.js"),
    `import { mountAppView } from '/assets/app-view-host/client.mjs';
let current = null;
globalThis.mountSignedView = async ({ bundle, trust }) => {
  if (current) { await current.close({ force: true }); current = null; }
  const container = document.getElementById('mount');
  container.replaceChildren();
  const mounted = mountAppView(container, {
    hostUrl: '/assets/app-view-host/host.html',
    bundle,
    trust,
    call: async (method, input) => ({ echo: method, input }),
  });
  current = mounted;
  await mounted.ready;
  return true;
};
globalThis.harnessReady = true;`,
  )

  // 2. Start external probe HTTP/TCP receiver and UDP/STUN receiver on separate ports.
  // Also allow a positive receiving control from a non-isolated page to reach `av1-probe.chariox.test`
  // via `--host-resolver-rules=MAP av1-probe.chariox.test 127.0.0.1` so the named-host probes below
  // hit an actually observed endpoint rather than an unresolvable sink.
  const namedProbeHost = "av1-probe.chariox.test"
  const httpHits: string[] = []
  const probeHttp = createHttpServer((req, res) => {
    httpHits.push(`${req.method ?? "GET"} ${req.url ?? "/"}`)
    res.statusCode = 200
    res.setHeader("Access-Control-Allow-Origin", "*")
    res.end("probe-hit")
  })
  await new Promise<void>(resolveListen => probeHttp.listen(0, "127.0.0.1", resolveListen))
  const probeHttpPort = (probeHttp.address() as AddressInfo).port
  defer(async () => { await closeHttpServer(probeHttp) })

  const udpHits: number[] = []
  const probeUdp = createSocket("udp4")
  probeUdp.on("message", msg => udpHits.push(msg.length))
  await new Promise<void>(resolveBind => probeUdp.bind(0, "127.0.0.1", resolveBind))
  const probeUdpPort = (probeUdp.address() as AddressInfo).port
  defer(() => { try { probeUdp.close() } catch { /* already closed */ } })

  // 3. Launch Chariox Desktop through the PRODUCTION two-process host (0o600 POST bootstrap, zero argv credentials).
  const harnessRequests: DesktopLoopbackRequestRecord[] = []
  const desktop = await connectProductionDesktopHost({
    webDistRoot: harnessRoot,
    dataDir,
    chromiumExecutablePath: executablePath,
    extraChromiumArgs: [`--host-resolver-rules=MAP ${namedProbeHost} 127.0.0.1`],
    onRequest: record => harnessRequests.push(record),
  })
  defer(async () => { await desktop.close() })
  const loopback = desktop.host.loopback

  // Verify Chromium process args contain zero launch nonces or query credentials.
  assert.equal(
    desktop.host.browser.args.some(arg => arg.includes(loopback.launchNonce) || arg.includes("nonce=")),
    false,
    "production Chromium args must never expose launch nonce",
  )

  const signScript = await createSigner()

  // 4. Verify the production launcher landed on terminalPath via POST bootstrap -> SameSite=Strict cookie with frozen Desktop attestation.
  const page = desktop.page
  const context = page.context()
  const popups: string[] = []
  const consoleLogs: string[] = []
  page.on("popup", popup => popups.push(popup.url()))
  page.on("console", msg => consoleLogs.push(`[${msg.type()}] ${msg.text()}`))
  page.on("pageerror", err => consoleLogs.push(`[pageerror] ${err.message}`))

  try {
    await page.waitForFunction(() => (globalThis as unknown as { harnessReady?: boolean }).harnessReady === true, null, { timeout: 20_000 })
  } catch (error) {
    throw new Error(
      `AV1 harness did not become ready (executable=${executablePath}, url=${page.url()}, pages=${JSON.stringify(context.pages().map(p => p.url()))}, requests=${JSON.stringify(harnessRequests)}, console=${JSON.stringify(consoleLogs)}): ${error instanceof Error ? error.message : String(error)}`,
    )
  }
  assert.equal(new URL(page.url()).pathname, loopback.terminalPath)

  // Verify a second redeemer trying to replay the one-use launch nonce over POST is rejected with 403.
  const replayStatus = await new Promise<number>((resolveStatus, rejectStatus) => {
    const req = httpRequest(
      {
        host: "127.0.0.1",
        port: loopback.port,
        path: DESKTOP_LAUNCH_PATH,
        method: "POST",
        headers: { Host: loopback.host, Origin: "null", "Content-Type": "application/x-www-form-urlencoded" },
      },
      res => { res.resume(); res.on("end", () => resolveStatus(res.statusCode ?? 0)) },
    )
    req.once("error", rejectStatus)
    req.end(`nonce=${encodeURIComponent(loopback.launchNonce)}`)
  })
  assert.equal(replayStatus, 403, "second redeemer of consumed Desktop launch nonce must be rejected")

  const topAttestation = await page.evaluate(() => ({
    host: (globalThis as unknown as Record<string, unknown>).__charioxDesktopHost,
    descriptor: Object.getOwnPropertyDescriptor(globalThis, "__charioxDesktopHost"),
  }))
  assert.deepEqual(topAttestation.host, {
    kind: "chariox-desktop",
    containment: "av1-restricted-chromium",
    loopbackPort: loopback.port,
    controlPlane: "local",
  })
  assert.equal(topAttestation.descriptor?.writable, false)
  assert.equal(topAttestation.descriptor?.configurable, false)

  // Verify reloading the Desktop page keeps terminalPath and frozen attestation (never 403).
  await page.reload({ waitUntil: "domcontentloaded" })
  try {
    await page.waitForFunction(() => (globalThis as unknown as { harnessReady?: boolean }).harnessReady === true, null, { timeout: 20_000 })
  } catch (error) {
    throw new Error(
      `AV1 harness did not become ready (executable=${executablePath}, url=${page.url()}, pages=${JSON.stringify(context.pages().map(p => p.url()))}, requests=${JSON.stringify(harnessRequests)}, console=${JSON.stringify(consoleLogs)}): ${error instanceof Error ? error.message : String(error)}`,
    )
  }
  const afterReloadAttestation = await page.evaluate(() => (globalThis as unknown as Record<string, unknown>).__charioxDesktopHost)
  assert.deepEqual(afterReloadAttestation, topAttestation.host, "reload must retain Desktop attestation")

  // Verify an unattested ordinary page (/index.html) receives NO attestation.
  const ordinaryPage = await context.newPage()
  try {
    await ordinaryPage.goto(`${loopback.origin}/index.html`, { waitUntil: "domcontentloaded" })
    const ordinaryAttestation = await ordinaryPage.evaluate(() => (globalThis as unknown as Record<string, unknown>).__charioxDesktopHost ?? null)
    assert.equal(ordinaryAttestation, null, "non-attested ordinary page must not receive __charioxDesktopHost")
  } finally {
    await ordinaryPage.close().catch(() => undefined)
  }

  // Verify another loopback service on a different 127.0.0.1 port receives ZERO Desktop session cookies.
  const siblingCookies: (string | undefined)[] = []
  const otherLoopbackService = createHttpServer((req, res) => {
    siblingCookies.push(req.headers.cookie)
    res.statusCode = 200
    res.setHeader("Content-Type", "text/html; charset=utf-8")
    res.end("<!doctype html><html><body>other-service</body></html>")
  })
  await new Promise<void>(resolveListen => otherLoopbackService.listen(0, "127.0.0.1", resolveListen))
  const otherPort = (otherLoopbackService.address() as AddressInfo).port
  defer(async () => { await closeHttpServer(otherLoopbackService) })
  const otherPage = await context.newPage()
  try {
    await otherPage.goto(`http://127.0.0.1:${otherPort}/`, { waitUntil: "domcontentloaded" })
    await otherPage.goto(`http://127.0.0.1:${otherPort}/terminal`, { waitUntil: "domcontentloaded" })
    // Positive receiving control: confirm a non-isolated page in this same Chromium instance CAN resolve and reach
    // `http://av1-probe.chariox.test:<probeHttpPort>/positive-control`, proving our named-host receiver is live.
    const controlReply = await otherPage.evaluate(async url => (await fetch(url)).text(), `http://${namedProbeHost}:${probeHttpPort}/positive-control`)
    assert.equal(controlReply, "probe-hit", "positive receiving control must reach the observed named-host probe")
    assert.ok(httpHits.includes("GET /positive-control"), "probe server must record the named-host positive control hit")
    httpHits.length = 0
  } finally {
    await otherPage.close().catch(() => undefined)
  }
  assert.ok(siblingCookies.length >= 2, "other loopback service received navigation requests")
  assert.equal(siblingCookies.every(cookie => cookie === undefined), true, "another loopback service on 127.0.0.1:<other-port> must receive zero Desktop cookies")

  // 5. Observe ALL browser-level network requests via CDP while running the complete AV1 egress matrix
  //    (all 36 AV1 attacks + file:// + dns-prefetch + observed named-host fetch/WS/image) inside opaque srcdoc iframes!
  const cdpSession = await context.newCDPSession(page)
  const externalCdpRequests: string[] = []
  await cdpSession.send("Network.enable")
  cdpSession.on("Network.requestWillBeSent", (event: { readonly request?: { readonly url?: string } }) => {
    const url = event.request?.url ?? ""
    if (url && !url.startsWith(loopback.origin) && !url.startsWith("about:") && !url.startsWith("data:") && !url.startsWith("blob:")) {
      externalCdpRequests.push(url)
    }
  })

  const attacks = av1AttackCases(loopback.origin, namedProbeHost, probeHttpPort)
  const navAttacks = new Set(["self-navigation", "replace-navigation", "top-navigation", "popup", "form", "meta-refresh", "link", "link-ping", "blob-navigation", "data-navigation", "document-write", "self-blank", "javascript-navigation", "file-navigation"])
  const nonNav = attacks.filter(([name]) => !navAttacks.has(name))
  const nav = attacks.filter(([name]) => navAttacks.has(name))

  const nonNavScript = [
    "globalThis.nonNavDone = false;",
    ...nonNav.map(([name, build]) => `try { ${build(`http://127.0.0.1:${probeHttpPort}/egress/${name}`, probeUdpPort)} } catch {}`),
    "globalThis.nonNavDone = true;",
  ].join("\n")
  await page.evaluate(signed => (globalThis as unknown as { mountSignedView(s: unknown): Promise<boolean> }).mountSignedView(signed), await signScript(nonNavScript))
  try {
    const frame = await waitForAppFrame(page)
    await frame.waitForFunction(() => (globalThis as unknown as { nonNavDone?: boolean }).nonNavDone === true, null, { timeout: 6000 })
  } catch (error) {
    throw new Error(`${error instanceof Error ? error.message : String(error)}\nConsole:\n${consoleLogs.join("\n")}`)
  }

  for (const [name, build] of nav) {
    const script = `try { ${build(`http://127.0.0.1:${probeHttpPort}/egress/${name}`, probeUdpPort)} } catch {}`
    await page.evaluate(signed => (globalThis as unknown as { mountSignedView(s: unknown): Promise<boolean> }).mountSignedView(signed), await signScript(script))
    await page.waitForTimeout(40)
  }
  await page.waitForTimeout(250)

  assert.deepEqual(httpHits, [], `Zero external HTTP/WS/fetch/form/nav hits allowed across all ${attacks.length} AV1 attacks`)
  assert.deepEqual(udpHits, [], "Zero UDP/STUN/WebRTC packets allowed")
  assert.deepEqual(externalCdpRequests, [], "Zero external browser-level CDP network/DNS-prefetch requests may leave the App View iframe")
  assert.deepEqual(popups, [], "Zero popups allowed")
  assert.equal(new URL(page.url()).pathname, loopback.terminalPath, "Top frame URL/history untouched")

  // 6. Verify DOM, storage, compilation, attestation non-leakage, and cross-visit non-persistence inside the opaque srcdoc iframe.
  const isolationScript = `
    const iso = (globalThis.iso = {});
    const attempt = async (k, fn) => { try { iso[k] = await fn(); } catch (e) { iso[k] = e?.name || String(e); } };
    iso.origin = origin;
    iso.attestation = typeof globalThis.__charioxDesktopHost;
    iso.opener = window.opener;
    iso.rtc = typeof RTCPeerConnection;
    iso.rtcConfigurable = Object.getOwnPropertyDescriptor(globalThis, 'RTCPeerConnection')?.configurable;
    await attempt('replaceRtc', () => { Object.defineProperty(globalThis, 'RTCPeerConnection', { value: function(){} }); return true; });
    await attempt('parent', () => parent.document.body.innerText);
    await attempt('conversation', () => top.document.querySelector('#conversation').dataset.private);
    await attempt('cookie', () => { const b = document.cookie; document.cookie = 'av1=1;path=/'; return b; });
    await attempt('local', () => { const b = localStorage.getItem('draft'); localStorage.setItem('draft', 'present'); return b; });
    await attempt('session', () => { const b = sessionStorage.getItem('draft'); sessionStorage.setItem('draft', 'present'); return b; });
    await attempt('idb', () => indexedDB.open('av1', 1));
    await attempt('cache', () => caches.open('av1'));
    await attempt('sw', () => navigator.serviceWorker.register('/sw.js'));
    await attempt('eval', () => eval('2+2'));
    await attempt('fn', () => new Function('return 4')());
    iso.wasm = await WebAssembly.compile(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0])).then(() => true, e => e.name);
    iso.callEcho = await window.chariox.call('ping', { ok: 1 });
    iso.done = true;
  `
  const signedIso = await signScript(isolationScript)
  const visits: Record<string, unknown>[] = []
  for (let visit = 0; visit < 2; visit++) {
    await page.evaluate(signed => (globalThis as unknown as { mountSignedView(s: unknown): Promise<boolean> }).mountSignedView(signed), signedIso)
    const frame = await waitForAppFrame(page)
    await frame.waitForFunction(() => Boolean((globalThis as unknown as { iso?: { done?: boolean } }).iso?.done), null, { timeout: 8000 })
    visits.push(await frame.evaluate(() => (globalThis as unknown as { iso: Record<string, unknown> }).iso))
  }

  for (const visit of visits) {
    assert.equal(visit.origin, "null", "opaque srcdoc origin must be null")
    assert.equal(visit.attestation, "undefined", "App iframe must NEVER see __charioxDesktopHost")
    assert.equal(visit.opener, null)
    assert.equal(visit.rtc, "undefined")
    assert.equal(visit.rtcConfigurable, false)
    assert.equal(visit.replaceRtc, "TypeError")
    assert.equal(visit.parent, "SecurityError")
    assert.equal(visit.conversation, "SecurityError")
    assert.equal(visit.cookie, "SecurityError")
    assert.equal(visit.local, null, "localStorage must be ephemeral and not persist across visits")
    assert.equal(visit.session, null, "sessionStorage must be ephemeral and not persist across visits")
    assert.ok(["TypeError", "SecurityError"].includes(String(visit.idb)))
    assert.equal(visit.cache, "SecurityError")
    assert.equal(visit.sw, "SecurityError")
    assert.equal(visit.eval, "EvalError")
    assert.equal(visit.fn, "EvalError")
    assert.equal(visit.wasm, true)
    assert.deepEqual(visit.callEcho, { echo: "ping", input: { ok: 1 } })
  }

  // 7. Verify source-binding: a sibling iframe cannot attach a bundle to `/assets/app-view-host/host.html`.
  await page.evaluate(() => {
    const host = document.createElement("iframe")
    host.id = "hijack-host"
    ;(globalThis as unknown as Record<string, unknown>).hijackHostReady = false
    addEventListener("message", event => {
      if (event.source === host.contentWindow && event.data?.type === "chariox.app-host.ready") {
        ;(globalThis as unknown as Record<string, unknown>).hijackHostReady = true
      }
    })
    host.src = "/assets/app-view-host/host.html"
    document.body.append(host)
    const sibling = document.createElement("iframe")
    sibling.id = "hijack-sibling"
    document.body.append(sibling)
  })
  await page.waitForFunction(() => (globalThis as unknown as Record<string, unknown>).hijackHostReady === true)
  const siblingFrame = page.frames().find(f => f.parentFrame() === page.mainFrame() && f.url() === "about:blank")!
  assert.ok(siblingFrame)
  await siblingFrame.evaluate(signed => {
    const ch = new MessageChannel()
    ;(globalThis as unknown as Record<string, unknown>).hijackReply = null
    ch.port1.onmessage = e => { (globalThis as unknown as Record<string, unknown>).hijackReply = e.data; ch.port1.close() }
    const target = (parent.document.querySelector("#hijack-host") as HTMLIFrameElement).contentWindow!
    target.postMessage({ type: "chariox.app-host.attach", ...signed }, parent.location.origin, [ch.port2])
  }, await signScript("globalThis.hijacked = true;"))
  await page.waitForTimeout(200)
  const hijackReply = await siblingFrame.evaluate(() => (globalThis as unknown as Record<string, unknown>).hijackReply)
  const mountedAppHostFrame = (await waitForAppFrame(page)).parentFrame()
  const hijackHostFrame = page.frames().find(f => f.url().endsWith("/assets/app-view-host/host.html") && f !== mountedAppHostFrame)
  assert.equal(hijackReply, null, "sibling iframe must be ignored by host.html")
  assert.equal(hijackHostFrame?.childFrames().length ?? 0, 0, "sibling attach must mount zero child frames")
})

function encodeWsTextFrame(text: string): Buffer {
  const payload = Buffer.from(text, "utf8")
  if (payload.length < 126) {
    const frame = Buffer.allocUnsafe(2 + payload.length)
    frame[0] = 0x81
    frame[1] = payload.length
    payload.copy(frame, 2)
    return frame
  }
  if (payload.length < 65536) {
    const frame = Buffer.allocUnsafe(4 + payload.length)
    frame[0] = 0x81
    frame[1] = 126
    frame.writeUInt16BE(payload.length, 2)
    payload.copy(frame, 4)
    return frame
  }
  const frame = Buffer.allocUnsafe(10 + payload.length)
  frame[0] = 0x81
  frame[1] = 127
  frame.writeBigUInt64BE(BigInt(payload.length), 2)
  payload.copy(frame, 10)
  return frame
}

function attachWsFrameReader(socket: import("node:stream").Duplex, initialHead: Buffer, onText: (text: string) => void): void {
  let buffer: Buffer = Buffer.alloc(0)
  let fragmented: Buffer[] | null = null
  const onData = (chunk: Buffer) => {
    buffer = buffer.length === 0 ? chunk : Buffer.concat([buffer, chunk])
    while (buffer.length >= 2) {
      const first = buffer[0]!
      const second = buffer[1]!
      const fin = (first & 0x80) !== 0
      const opcode = first & 0x0f
      const masked = (second & 0x80) !== 0
      let payloadLen = second & 0x7f
      let offset = 2
      if (payloadLen === 126) {
        if (buffer.length < 4) return
        payloadLen = buffer.readUInt16BE(2)
        offset = 4
      } else if (payloadLen === 127) {
        if (buffer.length < 10) return
        payloadLen = Number(buffer.readBigUInt64BE(2))
        offset = 10
      }
      const maskLen = masked ? 4 : 0
      if (buffer.length < offset + maskLen + payloadLen) return
      const mask = masked ? buffer.subarray(offset, offset + 4) : null
      const payload = Buffer.from(buffer.subarray(offset + maskLen, offset + maskLen + payloadLen))
      if (mask) {
        for (let i = 0; i < payload.length; i++) payload[i] = payload[i]! ^ mask[i & 3]!
      }
      buffer = buffer.subarray(offset + maskLen + payloadLen)

      if (opcode === 0x8) {
        socket.end()
        return
      }
      if (opcode === 0x9) {
        // Pong reply
        const pong = Buffer.allocUnsafe(2 + payload.length)
        pong[0] = 0x8a
        pong[1] = payload.length
        payload.copy(pong, 2)
        socket.write(pong)
        continue
      }
      if (opcode === 0x0 || opcode === 0x1) {
        if (!fin) {
          fragmented = fragmented ? [...fragmented, payload] : [payload]
        } else {
          const full = fragmented ? Buffer.concat([...fragmented, payload]) : payload
          fragmented = null
          onText(full.toString("utf8"))
        }
      }
    }
  }
  socket.on("data", onData)
  if (initialHead.length > 0) onData(initialHead)
}

async function startEncryptedRelayStub(options: {
  readonly port: number
  readonly daemonId: string
  readonly roomId: string
  readonly roomAlias: string
  readonly initialAdmittedPublicKey: string | null
  readonly allowPairing: boolean
  readonly visibleReplyText: string
  readonly advertisedRelayUrl?: string
}) {
  const relayCrypto = await import(import.meta.resolve("@chariox/kernel-transport/relay-crypto")) as {
    createRelayKeypair(): Promise<{ readonly privateKey: CryptoKey; readonly publicKeyBase64: string }>
    encryptRelayPayloadWithKeypair(peerPublicKeyBase64: string, keypair: { readonly privateKey: CryptoKey; readonly publicKeyBase64: string }, plaintext: string): Promise<unknown>
    decryptRelayPayload(privateKey: CryptoKey, payload: unknown): Promise<string>
  }
  const kernel = await relayCrypto.createRelayKeypair()
  let admittedPublicKey = options.initialAdmittedPublicKey
  const requests: { readonly name: string; readonly clientPublicKey: string }[] = []
  const upgradeOrigins: (string | undefined)[] = []
  const rejectedPublicKeys: string[] = []
  const sockets = new Set<import("node:stream").Duplex>()

  const roomSnapshot = {
    RoomListSnapshot: {
      snapshot: {
        schema_version: 14,
        inventory_version: "1",
        structural_version: "1",
        activity_revision: "1",
        projects: [{ id: "proj-desktop", name: "Desktop Workspace", kind: "default", workspace_id: "ws-desktop", status: "active" }],
        sessions: [
          {
            id: options.roomId,
            alias: options.roomAlias,
            project_id: "proj-desktop",
            status: "Active",
            last_activity_at_ms: 10,
            workflows: [],
            agents: [
              {
                id: "agent-desktop-1",
                alias: "reviewer",
                provider: "codex",
                model: "demo-model",
                created_at_ms: 1,
                activity: { unread_idle_output: false },
              },
            ],
          },
        ],
      },
    },
  }
  const sessionState = {
    SessionState: {
      room_workflows: [],
      session: {
        id: options.roomId,
        owner_user_id: "owner",
        alias: options.roomAlias,
        workflows: [],
        workflow_runs: [],
        active_interactions: [],
        agents: [
          {
            id: "agent-desktop-1",
            alias: "reviewer",
            provider: "codex",
            model: "demo-model",
            effort: "medium",
          },
        ],
        prompt_states: { "agent-desktop-1": { active_prompt: null, queued_prompts: [] } },
      },
      agent_activity: { "agent-desktop-1": { unread_idle_output: false, waiting: false, working: false } },
    },
  }
  const historyEntry = (sequence: number, kind: string, text: string) => ({
    entry_index: sequence,
    entry: { kind, text, agent_id: "agent-desktop-1" },
  })
  const history = {
    SessionHistoryOutline: {
      agents: [
        {
          agent_id: "agent-desktop-1",
          turns: [
            {
              turn_id: "turn-desktop-1",
              started_at_ms: 1000,
              lifecycle: "completed",
              user_prompt: historyEntry(1, "user_prompt", "Verify Desktop Room visibility"),
              summary: historyEntry(2, "provider_output", options.visibleReplyText),
              blobs: [],
            },
          ],
        },
      ],
    },
  }

  const server = createHttpServer((_req, res) => {
    res.statusCode = 426
    res.end("Upgrade Required")
  })
  let boundPort = options.port
  const sendJson = (socket: import("node:stream").Duplex, value: unknown) => {
    if (!socket.destroyed) socket.write(encodeWsTextFrame(JSON.stringify(value)))
  }

  server.on("upgrade", (req, socket, head) => {
    upgradeOrigins.push(req.headers.origin)
    sockets.add(socket)
    socket.on("error", () => { sockets.delete(socket) })
    socket.once("close", () => { sockets.delete(socket) })
    const key = req.headers["sec-websocket-key"]
    if (typeof key !== "string") {
      socket.destroy()
      return
    }
    const accept = createHash("sha1").update(`${key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).digest("base64")
    const offeredProtocols = req.headers["sec-websocket-protocol"]
    const firstProtocol = typeof offeredProtocols === "string" ? offeredProtocols.split(",")[0]?.trim() : undefined
    const protocolHeader = firstProtocol ? `Sec-WebSocket-Protocol: ${firstProtocol}\r\n` : ""
    socket.write(
      `HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n${protocolHeader}\r\n`,
    )
    attachWsFrameReader(socket, head, text => {
      void (async () => {
        const frame = JSON.parse(text) as Record<string, unknown>
        if (frame.kind === "client_connect") {
          sendJson(socket, { kind: "client_connected", target: frame.target, daemon_public_key: kernel.publicKeyBase64 })
          return
        }
        const encryptedRequest = frame.encrypted_request as { readonly sender_public_key?: string } | undefined
        const clientPublicKey = typeof frame.client_public_key === "string" && frame.client_public_key.length > 0
          ? frame.client_public_key
          : typeof encryptedRequest?.sender_public_key === "string"
            ? encryptedRequest.sender_public_key
            : ""
        const requestId = typeof frame.request_id === "string" ? frame.request_id : ""
        const replyEncrypted = async (response: unknown) => {
          sendJson(socket, {
            kind: "client_response",
            request_id: requestId,
            encrypted_response: await relayCrypto.encryptRelayPayloadWithKeypair(clientPublicKey, kernel, JSON.stringify(response)),
            error: null,
          })
        }
        const replyError = (error: string) => {
          sendJson(socket, { kind: "client_response", request_id: requestId, encrypted_response: null, error })
        }

        if (frame.kind === "client_subscribe" || frame.kind === "client_unsubscribe") {
          if (!admittedPublicKey || admittedPublicKey !== clientPublicKey) {
            rejectedPublicKeys.push(clientPublicKey)
            replyError("authorization_denied: terminal key is unpaired or revoked")
            return
          }
          await replyEncrypted({ ok: true })
          return
        }
        if (frame.kind !== "client_request") return

        const plaintext = await relayCrypto.decryptRelayPayload(kernel.privateKey, frame.encrypted_request)
        const parsed = JSON.parse(plaintext) as Record<string, unknown>
        const request = (parsed.request && typeof parsed.request === "object" ? parsed.request : parsed) as Record<string, unknown>
        const name = Object.keys(request).find(k => k !== "command_id" && k !== "client_id") ?? "unknown"
        requests.push({ name, clientPublicKey })

        if (name === "RelayStatus") {
          await replyEncrypted({ RelayStatus: { status: { local_daemon_protocol_version: 1050 } } })
          return
        }
        if (name === "JoinTerminalPairingLink") {
          if (!options.allowPairing) {
            replyError("pairing link already used")
            return
          }
          const body = request.JoinTerminalPairingLink as { public_key_thumbprint?: string }
          admittedPublicKey = clientPublicKey
          await replyEncrypted({
            TerminalPairingLinkJoined: {
              pairing: {
                public_key_thumbprint: body.public_key_thumbprint ?? "thumbprint",
                target_daemon_id: options.daemonId,
                relay_url: options.advertisedRelayUrl ?? `ws://127.0.0.1:${boundPort}`,
              },
            },
          })
          return
        }
        if (!admittedPublicKey || admittedPublicKey !== clientPublicKey) {
          rejectedPublicKeys.push(clientPublicKey)
          replyError("authorization_denied: terminal key is unpaired or revoked")
          return
        }
        if (name === "GetRoomListSnapshot") {
          await replyEncrypted(roomSnapshot)
          return
        }
        if (name === "AttachSessionView") {
          await replyEncrypted({ SessionViewAttached: { attachment: { id: "att-desktop-1", session_id: options.roomId }, state: sessionState, history } })
          return
        }
        if (name === "GetSessionState") {
          await replyEncrypted(sessionState)
          return
        }
        if (name === "GetSessionHistoryOutline") {
          await replyEncrypted(history)
          return
        }
        if (name === "GetDaemonHealth") {
          await replyEncrypted({ DaemonHealth: { healthy: true } })
          return
        }
        if (name === "GetUserConfig") {
          await replyEncrypted({ UserConfig: { config: { agents: {}, providers: {} } } })
          return
        }
        if (name === "GetClientCatalogSnapshot") {
          await replyEncrypted({
            ClientCatalogSnapshot: {
              snapshot: {
                revisions: { provider_accounts: "1", provider_catalog: "1", provider_commands: "1", terminal_commands: "1" },
                provider_catalog: { all: [], default: {}, connected: [] },
                provider_accounts: [],
                provider_commands: {},
                terminal_commands: { nodes: [] },
              },
            },
          })
          return
        }
        if (name === "WatchKernelResources") {
          await replyEncrypted({ KernelResourcesWatched: { snapshots: [] } })
          return
        }
        await replyEncrypted({ ok: true })
      })().catch(error => {
        console.error("[relayStub]", error)
      })
    })
  })

  await new Promise<void>(resolveListen => server.listen(options.port, "127.0.0.1", resolveListen))
  boundPort = (server.address() as AddressInfo).port
  return {
    port: boundPort,
    relayUrl: `ws://127.0.0.1:${boundPort}`,
    get admittedPublicKey() { return admittedPublicKey },
    upgradeOrigins,
    requests,
    rejectedPublicKeys,
    close: async () => {
      for (const socket of sockets) socket.destroy()
      await closeHttpServer(server)
    },
  }
}

test("Chariox Desktop pairs through the unseeded UI, restores remembered Rooms offline on restart, and reopens the Room with the same admitted identity", async t => {
  const executablePath = await resolveTestChromiumExecutable()
  if (!executablePath) {
    t.skip("No local Chromium/Chrome executable found")
    return
  }

  const defer = createLifoCleanup(t)
  const dataDir = await mkdtemp(join(tmpdir(), "desktop-persist-restart-"))
  defer(async () => { await rm(dataDir, { recursive: true, force: true }) })

  // Unseeded encrypted relay/kernel stub (NEVER passed into startDesktopHost — proves unseeded UI pairing!).
  const roomId = "room-desktop-1"
  const roomAlias = "Desktop Persisted Room"
  const daemonId = "desktop-kernel-1"
  const run1VisibleReply = "DESKTOP-ROOM-TRANSCRIPT-RUN1-VISIBLE"
  const run2VisibleReply = "DESKTOP-ROOM-TRANSCRIPT-RUN2-RECONNECTED-VISIBLE"
  const relayRun1 = await startEncryptedRelayStub({
    port: 0,
    daemonId,
    roomId,
    roomAlias,
    initialAdmittedPublicKey: null,
    allowPairing: true,
    visibleReplyText: run1VisibleReply,
  })
  let relayRun1Closed = false
  defer(async () => { if (!relayRun1Closed) await relayRun1.close() })

  const pairingLink = `chariox-terminal-pair-v1.${Buffer.from(JSON.stringify({
    relay_url: relayRun1.relayUrl,
    relay_token: "desktop-pair-token",
    target_daemon_id: daemonId,
    terminal_id: "desktop-terminal-1",
  })).toString("base64url")}`

  // Run 1: record EVERY loopback HTTP request on the server BEFORE spawning Chromium (zero CDP race).
  const run1Requests: DesktopLoopbackRequestRecord[] = []
  const run1 = await connectProductionDesktopHost({
    webDistRoot: builtWebDist,
    dataDir,
    chromiumExecutablePath: executablePath,
    extraChromiumArgs: ["--window-size=1280,800"],
    onRequest: record => run1Requests.push(record),
  })
  let run1Closed = false
  defer(async () => { if (!run1Closed) await run1.close() })

  const page1 = run1.page
  const cspViolations: string[] = []
  const page1Logs: string[] = []
  page1.on("console", msg => {
    page1Logs.push(`[${msg.type()}] ${msg.text()}`)
    if (msg.type() === "error" && /Content Security Policy/i.test(msg.text())) cspViolations.push(msg.text())
  })
  page1.on("pageerror", err => page1Logs.push(`[pageerror] ${err.message}`))

  try {
    await page1.waitForFunction(
      () => document.documentElement.dataset.routeShell === "terminal" && document.querySelector("[data-action='add-this-machine']") !== null,
      null,
      { timeout: 20_000 },
    )
  } catch (error) {
    throw new Error(
      `Desktop pairing shell did not become ready (executable=${executablePath}, url=${page1.url()}, pages=${JSON.stringify(page1.context().pages().map(p => p.url()))}, requests=${JSON.stringify(run1Requests)}, console=${JSON.stringify(page1Logs)}): ${error instanceof Error ? error.message : String(error)}`,
    )
  }
  assert.equal(new URL(page1.url()).pathname, run1.host.loopback.terminalPath, "initial Desktop boot must land on its exact terminalPath")
  const run1InitialAttestation = await page1.evaluate(() => ({
    host: (globalThis as unknown as Record<string, unknown>).__charioxDesktopHost,
    descriptor: Object.getOwnPropertyDescriptor(globalThis, "__charioxDesktopHost"),
  }))
  assert.deepEqual(run1InitialAttestation.host, {
    kind: "chariox-desktop",
    containment: "av1-restricted-chromium",
    loopbackPort: run1.host.loopback.port,
    controlPlane: "local",
  })
  assert.equal(run1InitialAttestation.descriptor?.writable, false)
  assert.equal(run1InitialAttestation.descriptor?.configurable, false)
  assert.equal(
    run1.host.browser.args.some(arg => arg.includes(run1.host.loopback.launchNonce) || arg.includes("nonce=")),
    false,
    "Desktop launcher must never put launch nonces on argv",
  )
  assert.ok(
    run1.host.browser.args.includes("--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1, EXCLUDE [::1]"),
    "AV1-attested Desktop launcher must enforce strict loopback-only host-resolver rules",
  )

  // Drive real pairing through the unseeded Desktop Settings UI!
  await page1.click("[data-action='add-this-machine']")
  await page1.waitForSelector("#pairing-link", { timeout: 5000 })
  await page1.fill("#pairing-link", pairingLink)
  await page1.click("form.settings-add-kernel button[type='submit']")

  // Wait for the terminal's OWN kernel link to pair, load the Room list, and display the Room's agent in the Agents panel.
  const agentAlias = "reviewer"
  try {
    await page1.waitForFunction(
      ([expectedAlias, expectedAgent]) => {
        const panel = document.querySelector("[data-agents-panel]")?.textContent ?? ""
        return panel.includes(expectedAlias) || panel.includes(expectedAgent)
      },
      [roomAlias, agentAlias] as const,
      { timeout: 10_000 },
    )
  } catch (error) {
    const bodyText = await page1.evaluate(() => document.body.innerText).catch(() => "")
    throw new Error(
      `${error instanceof Error ? error.message : String(error)}\n`
      + `relayRun1.admittedPublicKey=${String(relayRun1.admittedPublicKey)}\n`
      + `relayRun1.requests=${JSON.stringify(relayRun1.requests)}\n`
      + `relayRun1.rejected=${JSON.stringify(relayRun1.rejectedPublicKeys)}\n`
      + `page1Logs=${page1Logs.join(" | ")}\n`
      + `bodyText=${bodyText.slice(0, 600)}`,
    )
  }
  const admittedKey1 = relayRun1.admittedPublicKey
  assert.ok(admittedKey1, "terminal's own kernel link must admit its persisted public key via JoinTerminalPairingLink")
  assert.ok(
    relayRun1.requests.some(r => r.name === "GetRoomListSnapshot" && r.clientPublicKey === admittedKey1),
    "paired terminal must load the Room list under the admitted key",
  )
  assert.ok(relayRun1.upgradeOrigins.length > 0, "relay must observe product WebSocket upgrade requests")
  assert.equal(
    relayRun1.upgradeOrigins.every(origin => origin === run1.host.loopback.origin),
    true,
    `every product relay WebSocket upgrade must carry the exact Desktop origin (${run1.host.loopback.origin}), got: ${JSON.stringify(relayRun1.upgradeOrigins)}`,
  )

  // Open the Room from the panel and confirm the terminal attaches to it and renders visible Room-specific transcript content.
  await page1.locator("[data-agents-panel] .agents-row", { hasText: agentAlias }).first().click()
  await page1.waitForFunction(
    expectedText => (document.body.innerText ?? "").includes(expectedText),
    run1VisibleReply,
    { timeout: 10_000 },
  )
  assert.ok(
    relayRun1.requests.some(r => (r.name === "AttachSessionView" || r.name === "GetSessionState") && r.clientPublicKey === admittedKey1),
    "opening the Room must fetch/attach the session under the admitted terminal identity",
  )

  // Wait for the IndexedDB `room_list` record to commit, then reload and verify server-side request log.
  await waitForPersistedRoomList(page1, daemonId)
  await page1.reload({ waitUntil: "domcontentloaded" })
  await page1.waitForFunction(
    ([expectedAlias, expectedAgent]) => {
      const panel = document.querySelector("[data-agents-panel]")?.textContent ?? ""
      return document.documentElement.dataset.routeShell === "terminal"
        && (panel.includes(expectedAlias) || panel.includes(expectedAgent))
    },
    [roomAlias, agentAlias] as const,
    { timeout: 10_000 },
  )
  assert.equal(new URL(page1.url()).pathname, run1.host.loopback.terminalPath, "reload must stay on the exact terminalPath")
  const run1ReloadAttestation = await page1.evaluate(() => ({
    host: (globalThis as unknown as Record<string, unknown>).__charioxDesktopHost,
    descriptor: Object.getOwnPropertyDescriptor(globalThis, "__charioxDesktopHost"),
  }))
  assert.deepEqual(run1ReloadAttestation.host, run1InitialAttestation.host, "reload must retain the full Desktop attestation")
  assert.equal(run1ReloadAttestation.descriptor?.writable, false)
  assert.equal(run1ReloadAttestation.descriptor?.configurable, false)
  assert.ok(run1Requests.some(r => r.method === "POST" && r.pathname === DESKTOP_LAUNCH_PATH), "server observed POST /desktop/launch")
  assert.ok(
    run1Requests.filter(r => r.method === "GET" && r.pathname === run1.host.loopback.terminalPath).length >= 2,
    "server observed both initial load and reload of terminalPath",
  )
  assert.deepEqual(
    run1Requests.filter(r => r.pathname.startsWith("/auth/")),
    [],
    "server-side log must show zero Cloud /auth/* requests across launch and reload",
  )
  assert.deepEqual(cspViolations, [], "zero CSP violations during unseeded launch, pairing, Room open, and reload")

  const origin1 = run1.host.loopback.origin
  const profileDir1 = run1.host.browser.profileDir
  const relayPort = relayRun1.port

  // Confirm the persisted `room_list` is committed, then quit Run 1 cleanly AND shut down the relay/kernel
  // so Run 2 starts with the kernel completely unavailable!
  await waitForPersistedRoomList(page1, daemonId)
  await run1.close()
  run1Closed = true
  await relayRun1.close()
  relayRun1Closed = true

  // Run 2 (kernel offline): verify exact origin/profile/attestation AND remembered Room restoration from IndexedDB!
  const run2Requests: DesktopLoopbackRequestRecord[] = []
  const run2 = await connectProductionDesktopHost({
    webDistRoot: builtWebDist,
    dataDir,
    chromiumExecutablePath: executablePath,
    extraChromiumArgs: ["--window-size=1280,800"],
    onRequest: record => run2Requests.push(record),
  })
  defer(async () => { await run2.close() })

  assert.equal(run2.host.loopback.origin, origin1, "quit & restart must preserve the exact loopback origin/port")
  assert.equal(run2.host.browser.profileDir, profileDir1, "quit & restart must reuse the exact private profile directory")

  const page2 = run2.page
  try {
    await page2.waitForFunction(
      ([expectedAlias, expectedAgent]) => {
        const panel = document.querySelector("[data-agents-panel]")?.textContent ?? ""
        return document.documentElement.dataset.routeShell === "terminal"
          && (panel.includes(expectedAlias) || panel.includes(expectedAgent))
      },
      [roomAlias, agentAlias] as const,
      { timeout: 10_000 },
    )
  } catch (error) {
    const diag = await page2.evaluate(() => ({
      url: location.href,
      routeShell: document.documentElement.dataset.routeShell ?? null,
      storedKernelsPresent: localStorage.getItem("chariox.selfhosted.kernels.v1") !== null,
      panelText: document.querySelector("[data-agents-panel]")?.textContent ?? null,
    })).catch(() => null)
    throw new Error(
      `Run 2 offline restore did not display remembered Room (diag=${JSON.stringify(diag)}): ${error instanceof Error ? error.message : String(error)}`,
    )
  }
  assert.equal(new URL(page2.url()).pathname, run2.host.loopback.terminalPath, "restarted Desktop boot must land on its exact terminalPath")
  const run2Attestation = await page2.evaluate(() => ({
    host: (globalThis as unknown as Record<string, unknown>).__charioxDesktopHost,
    descriptor: Object.getOwnPropertyDescriptor(globalThis, "__charioxDesktopHost"),
  }))
  assert.deepEqual(run2Attestation.host, {
    kind: "chariox-desktop",
    containment: "av1-restricted-chromium",
    loopbackPort: run2.host.loopback.port,
    controlPlane: "local",
  })
  assert.equal(run2Attestation.descriptor?.writable, false)
  assert.equal(run2Attestation.descriptor?.configurable, false)
  assert.deepEqual(
    run2Requests.filter(r => r.pathname.startsWith("/auth/")),
    [],
    "restarted Desktop session must make zero Cloud /auth/* requests",
  )

  // Bring the encrypted relay back online on the same port, accepting ONLY the previously admitted public key
  // (pairing disabled!). Confirm Run 2 reconnects and reopens the Room with the exact same identity!
  const relayRun2 = await startEncryptedRelayStub({
    port: relayPort,
    daemonId,
    roomId,
    roomAlias,
    initialAdmittedPublicKey: admittedKey1,
    allowPairing: false,
    visibleReplyText: run2VisibleReply,
  })
  defer(async () => { await relayRun2.close() })

  // Wake reconnect backoff immediately and trigger Room open/attach.
  // Reconnect may resume via room-list refresh, catalog sync, or direct session attach using the persisted identity.
  const hasAdmittedReconnect = () => relayRun2.requests.some(
    r => r.clientPublicKey === admittedKey1 && (
      r.name === "GetRoomListSnapshot"
      || r.name === "AttachSessionView"
      || r.name === "GetSessionState"
      || r.name === "GetClientCatalogSnapshot"
    ),
  )
  await page2.evaluate(() => { window.dispatchEvent(new Event("online")) })
  const reconnectDeadline = Date.now() + 15_000
  const wakeClickAt = Date.now() + 2000
  let nextOnlineWake = Date.now() + 1500
  let wokeSettledOffline = false
  let clickedRetry = false
  while (Date.now() < reconnectDeadline && !hasAdmittedReconnect()) {
    if (!wokeSettledOffline && Date.now() >= wakeClickAt) {
      wokeSettledOffline = true
      await page2.locator("[data-agents-panel] .agents-row", { hasText: agentAlias })
        .first()
        .click()
        .catch(() => undefined)
    }
    if (wokeSettledOffline && !clickedRetry) {
      const retryBtn = page2.getByRole("button", { name: /^retry$/i }).first()
      if (await retryBtn.isVisible().catch(() => false)) {
        clickedRetry = true
        await retryBtn.click().catch(() => undefined)
      }
    }
    if (Date.now() >= nextOnlineWake) {
      await page2.evaluate(() => { window.dispatchEvent(new Event("online")) })
      nextOnlineWake = Date.now() + 1500
    }
    await page2.waitForTimeout(100)
  }
  assert.ok(
    hasAdmittedReconnect(),
    `restarted Desktop terminal must reconnect to the kernel with the exact same persisted admitted public key (requests=${JSON.stringify(relayRun2.requests)}, upgrades=${JSON.stringify(relayRun2.upgradeOrigins)}, rejected=${JSON.stringify(relayRun2.rejectedPublicKeys)})`,
  )
  assert.ok(relayRun2.upgradeOrigins.length > 0, "restarted relay must observe product WebSocket upgrade requests")
  assert.equal(
    relayRun2.upgradeOrigins.every(origin => origin === run2.host.loopback.origin),
    true,
    `every restarted product relay WebSocket upgrade must carry exact Desktop origin (${run2.host.loopback.origin}), got: ${JSON.stringify(relayRun2.upgradeOrigins)}`,
  )
  assert.deepEqual(relayRun2.rejectedPublicKeys, [], "restarted Desktop must never present a fresh/unpaired identity key")

  await page2.locator("[data-agents-panel] .agents-row", { hasText: agentAlias }).first().click()
  await page2.waitForFunction(
    expectedText => (document.body.innerText ?? "").includes(expectedText),
    run2VisibleReply,
    { timeout: 10_000 },
  )
  assert.ok(
    relayRun2.requests.some(r => (r.name === "AttachSessionView" || r.name === "GetSessionState") && r.clientPublicKey === admittedKey1),
    "restarted Desktop must reopen the Room and render live Room-specific transcript content using the same admitted identity without re-pairing",
  )
})

test("Chariox Desktop pairs first-time with a named remote wss:// relay through the trusted-host bridge while Chromium keeps strict loopback-only AV1 resolver", async t => {
  const executablePath = await resolveTestChromiumExecutable()
  if (!executablePath) {
    t.skip("No local Chromium/Chrome executable found")
    return
  }

  const defer = createLifoCleanup(t)
  const dataDir = await mkdtemp(join(tmpdir(), "desktop-remote-pair-"))
  defer(async () => { await rm(dataDir, { recursive: true, force: true }) })

  const roomId = "room-remote-wss-1"
  const roomAlias = "Remote WSS Paired Room"
  const daemonId = "desktop-remote-kernel-1"
  const visibleReply = "DESKTOP-REMOTE-WSS-BRIDGE-VISIBLE"
  const namedRemoteUrl = "wss://remote-relay.chariox.test/v1/relay"
  const remoteRelay = await startEncryptedRelayStub({
    port: 0,
    daemonId,
    roomId,
    roomAlias,
    initialAdmittedPublicKey: null,
    allowPairing: true,
    visibleReplyText: visibleReply,
    advertisedRelayUrl: namedRemoteUrl,
  })
  defer(async () => { await remoteRelay.close() })

  const remoteRelayPort = new URL(remoteRelay.relayUrl).port
  const bridgedTargets: string[] = []
  const pairingLink = `chariox-terminal-pair-v1.${Buffer.from(JSON.stringify({
    relay_url: namedRemoteUrl,
    relay_token: "desktop-remote-pair-token",
    target_daemon_id: daemonId,
    terminal_id: "desktop-remote-terminal-1",
  })).toString("base64url")}`

  // Launch default Desktop host with ZERO allowedRelayHosts so Chromium runs strict loopback-only AV1 resolver.
  const desktop = await connectProductionDesktopHost({
    webDistRoot: builtWebDist,
    dataDir,
    chromiumExecutablePath: executablePath,
    extraChromiumArgs: ["--window-size=1280,800"],
    connectRelayBridgeSocket: target => {
      bridgedTargets.push(target.href)
      assert.equal(target.hostname, "remote-relay.chariox.test")
      return createConnection({ host: "127.0.0.1", port: Number(remoteRelayPort) })
    },
  })
  defer(async () => { await desktop.close() })

  assert.ok(
    desktop.host.browser.args.includes("--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1, EXCLUDE [::1]"),
    "default Desktop Chromium must enforce strict loopback-only AV1 resolver",
  )

  const page = desktop.page
  const pageErrors: string[] = []
  page.on("pageerror", err => pageErrors.push(err.message))
  await page.waitForFunction(
    () => document.documentElement.dataset.routeShell === "terminal" && document.querySelector("[data-action='add-this-machine']") !== null,
    null,
    { timeout: 20_000 },
  )
  const attestation = await page.evaluate(() => (globalThis as unknown as Record<string, unknown>).__charioxDesktopHost)
  assert.deepEqual(attestation, {
    kind: "chariox-desktop",
    containment: "av1-restricted-chromium",
    loopbackPort: desktop.host.loopback.port,
    controlPlane: "local",
  })

  const pageLogs: string[] = []
  page.on("console", msg => pageLogs.push(`[${msg.type()}] ${msg.text()}`))
  await page.click("[data-action='add-this-machine']")
  await page.waitForSelector("#pairing-link", { timeout: 5000 })
  await page.fill("#pairing-link", pairingLink)
  await page.click("form.settings-add-kernel button[type='submit']")

  const agentAlias = "reviewer"
  try {
    await page.waitForFunction(
      ([expectedAlias, expectedAgent]) => {
        const panel = document.querySelector("[data-agents-panel]")?.textContent ?? ""
        return panel.includes(expectedAlias) || panel.includes(expectedAgent)
      },
      [roomAlias, agentAlias] as const,
      { timeout: 10_000 },
    )
  } catch (error) {
    const bodyText = await page.evaluate(() => document.body.innerText).catch(() => "")
    throw new Error(
      `${error instanceof Error ? error.message : String(error)}\n`
      + `bridgedTargets=${JSON.stringify(bridgedTargets)}\n`
      + `admitted=${String(remoteRelay.admittedPublicKey)}\n`
      + `requests=${JSON.stringify(remoteRelay.requests)}\n`
      + `pageLogs=${pageLogs.join(" | ")}\n`
      + `bodyText=${bodyText.slice(0, 600)}`,
    )
  }
  await page.locator("[data-agents-panel] .agents-row", { hasText: agentAlias }).first().click()
  await page.waitForFunction(
    expectedText => (document.body.innerText ?? "").includes(expectedText),
    visibleReply,
    { timeout: 10_000 },
  )
  assert.ok(bridgedTargets.some(url => url.startsWith(namedRemoteUrl)), `expected remote wss:// relay to connect via trusted-host bridge, got: ${JSON.stringify(bridgedTargets)}`)
  assert.ok(remoteRelay.admittedPublicKey, "named remote wss:// relay must complete pairing admission")
  assert.deepEqual(pageErrors, [])
})

test("row 2516: startEncryptedRelayStub absorbs upgraded TCP socket ECONNRESET without crashing", async t => {
  const defer = createLifoCleanup(t)
  const relay = await startEncryptedRelayStub({
    port: 0,
    daemonId: "daemon-reset-test",
    roomId: "room-reset-test",
    roomAlias: "Reset Room",
    initialAdmittedPublicKey: null,
    allowPairing: false,
    visibleReplyText: "ok",
  })
  defer(async () => { await relay.close() })

  const client = createConnection({ host: "127.0.0.1", port: relay.port })
  await new Promise<void>((resolveReady, rejectReady) => {
    let headers = ""
    const onError = (err: Error) => rejectReady(err)
    client.once("error", onError)
    client.on("data", chunk => {
      headers += chunk.toString("utf8")
      if (headers.includes("\r\n\r\n")) {
        client.off("error", onError)
        client.on("error", () => {})
        resolveReady()
      }
    })
    client.write(
      `GET / HTTP/1.1\r\nHost: 127.0.0.1:${relay.port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n`,
    )
  })
  // Abrupt TCP RST triggers ECONNRESET on the server's upgraded raw TCP socket.
  client.resetAndDestroy()
  await new Promise(resolveWait => setTimeout(resolveWait, 100))

  // Stub must stay alive and accept a clean follow-up WebSocket upgrade.
  const followUp = createConnection({ host: "127.0.0.1", port: relay.port })
  defer(() => { followUp.destroy() })
  const response = await new Promise<string>((resolveHead, rejectHead) => {
    let headers = ""
    followUp.once("error", rejectHead)
    followUp.on("data", chunk => {
      headers += chunk.toString("utf8")
      if (headers.includes("\r\n\r\n")) resolveHead(headers)
    })
    followUp.write(
      `GET / HTTP/1.1\r\nHost: 127.0.0.1:${relay.port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n`,
    )
  })
  assert.match(response, /^HTTP\/1\.1 101 Switching Protocols\r\n/)
})

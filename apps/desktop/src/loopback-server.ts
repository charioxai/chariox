// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Trusted local loopback asset host for Chariox Desktop (Stage 1 Plan Section 4.3.1).
// Serves built static Web OS assets, `/assets/app-view-host/host.html`, local host bridges, and an
// authenticated loopback-to-`wss://` encrypted relay tunnel on 127.0.0.1:<port> so the restricted
// Chromium renderer keeps strict loopback-only DNS (`MAP * ~NOTFOUND`) during remote relay pairing.
import { createHash, createHmac, randomBytes, timingSafeEqual } from "node:crypto"
import { readFile, stat } from "node:fs/promises"
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http"
import type { AddressInfo } from "node:net"
import { extname, isAbsolute, relative, resolve } from "node:path"
import type { Duplex } from "node:stream"
import { connect as connectTls } from "node:tls"

import { packDevFolder, readSignedCxappPackage, validateWatchDirectory, watchDevFolder, type DevFolderWatcher, type DevPackBundle } from "./dev-folder-watch.js"

export const APP_VIEW_HOST_PATH = "/assets/app-view-host/host.html"
export const TRUSTED_APP_VIEW_HOST_PATH = "/assets/app-view-host/trusted-host.html"
export const VISUAL_HOST_PATH = "/assets/visual-host/host.html"
export const DESKTOP_LAUNCH_PATH = "/desktop/launch"
export const DESKTOP_CONTROL_CHALLENGE_PATH = "/desktop/control/challenge"
export const DESKTOP_CONTROL_OPEN_WITH_PATH = "/desktop/control/open-with"
export const DESKTOP_TERMINAL_PATH = "/terminal"
export const DESKTOP_SESSION_COOKIE = "chariox_desktop_session"

export function computeDesktopHostChallengeProof(controlToken: string, clientNonce: string, serverNonce: string): string {
  return createHmac("sha256", controlToken)
    .update(`chariox-desktop-host-v1:${clientNonce}:${serverNonce}`)
    .digest("hex")
}

export function computeDesktopCliRequestProof(controlToken: string, serverNonce: string, bodySha256Hex: string): string {
  return createHmac("sha256", controlToken)
    .update(`chariox-desktop-cli-v1:${serverNonce}:${bodySha256Hex}`)
    .digest("hex")
}

const MAX_LAUNCH_BODY_BYTES = 4096
const MAX_OPEN_WITH_CONTROL_BODY_BYTES = 1024 * 1024

const contentTypes: Readonly<Record<string, string>> = {
  ".css": "text/css; charset=utf-8",
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".map": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".woff2": "font/woff2",
  ".ttf": "font/ttf",
}

const staticAssetPrefixes = ["/assets/", "/kernel/", "/react/", "/styles/", "/vendor/", "/ui/"]

// Attested Desktop terminal documents may connect to any named `wss://` relay, HTTPS control/pairing
// endpoints, and unseeded loopback WebSocket relays without requiring a startup seed.
const attestedDesktopLoopbackWsOrigins: readonly string[] = [
  "ws://127.0.0.1:*",
  "ws://localhost:*",
]

export interface DesktopLocalKernelConfig {
  readonly kernelId: string
  readonly displayName: string
  readonly relayUrl: string
  readonly relayToken: string
  readonly terminalId: string
}

export type DesktopContainmentMode = "av1-restricted-chromium" | "desktop-shell"

export interface DesktopAttestation {
  readonly kind: "chariox-desktop"
  readonly containment: DesktopContainmentMode
  readonly loopbackPort: number
  readonly controlPlane: "local"
  readonly localKernel?: DesktopLocalKernelConfig
}

export interface DesktopLoopbackRequestRecord {
  readonly method: string
  readonly pathname: string
  readonly host?: string
  readonly origin?: string
}

export interface DesktopLoopbackServerOptions {
  /** Absolute directory of built `@chariox/ui` `dist/` assets. */
  readonly webDistRoot: string
  /** Optional override for listening port (default `0` = OS ephemeral port). */
  readonly port?: number
  /** Optional fixed nonce for deterministic tests; defaults to 256-bit CSPRNG token. */
  readonly launchNonce?: string
  /** Containment level enforced by the launched browser; only strict loopback-only launches may attest `"av1-restricted-chromium"`. */
  readonly containment?: DesktopContainmentMode
  /** Optional local/self-hosted kernel relay endpoint seeded into the Desktop terminal's local control plane. */
  readonly localKernel?: DesktopLocalKernelConfig
  /** Optional callback invoked immediately when the one-use launch nonce is consumed. */
  readonly onNonceConsumed?: () => void
  /** Optional synchronous request observer attached before listening (for diagnostics and race-free testing). */
  readonly onRequest?: (record: DesktopLoopbackRequestRecord) => void
  /** Optional upstream socket connector for the authenticated `wss://` relay bridge (defaults to TLS). */
  readonly connectRelayBridgeSocket?: (target: URL) => Duplex
}

export interface DesktopOpenWithFile {
  readonly name: string
  readonly bodyBase64: string
  readonly mimeType?: string
}

export interface DesktopOpenWithDelivery {
  readonly deliveryId: string
  readonly installationId: string
  readonly targetWindowId?: string
  readonly files: readonly DesktopOpenWithFile[]
}

export interface DesktopLoopbackServer {
  readonly port: number
  readonly host: string
  readonly origin: string
  readonly launchNonce: string
  readonly launchEndpoint: string
  readonly controlToken: string
  readonly terminalPath: string
  readonly relayBridgePath: string
  readonly sessionCookieName: string
  readonly attestation: DesktopAttestation
  readonly server: Server
  /** Queues an OS Open-With file handoff for delivery to the attested Desktop shell (consumed once). */
  dispatchOpenWith(event: {
    readonly installationId: string
    readonly files: readonly DesktopOpenWithFile[]
    readonly targetWindowId?: string
  }): string
  close(): Promise<void>
}

function constantTimeEquals(a: string, b: string): boolean {
  const left = Buffer.from(a, "utf8")
  const right = Buffer.from(b, "utf8")
  if (left.length !== right.length) return false
  return timingSafeEqual(left, right)
}

function readCookieValue(request: IncomingMessage, name: string): string | null {
  const raw = request.headers.cookie
  if (typeof raw !== "string" || !raw) return null
  for (const part of raw.split(";")) {
    const eq = part.indexOf("=")
    if (eq === -1) continue
    if (part.slice(0, eq).trim() === name) return part.slice(eq + 1).trim()
  }
  return null
}

function readBoundedBody(request: IncomingMessage, maxBytes: number): Promise<string | null> {
  return new Promise((resolveBody, rejectBody) => {
    const chunks: Buffer[] = []
    let total = 0
    let exceeded = false
    request.on("data", chunk => {
      const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)
      total += buf.byteLength
      if (total > maxBytes) {
        exceeded = true
        request.resume()
        return
      }
      chunks.push(buf)
    })
    request.once("end", () => resolveBody(exceeded ? null : Buffer.concat(chunks).toString("utf8")))
    request.once("error", rejectBody)
  })
}

function scriptSha256(scriptBody: string): string {
  return `'sha256-${createHash("sha256").update(scriptBody, "utf8").digest("base64")}'`
}

function validateLocalKernelConnectOrigin(localKernel: DesktopLocalKernelConfig | undefined): string | null {
  if (!localKernel) return null
  let parsed: URL
  try {
    parsed = new URL(localKernel.relayUrl)
  } catch {
    throw new Error(`Invalid Desktop localKernel relayUrl: ${localKernel.relayUrl}`)
  }
  if (parsed.protocol === "wss:") return null
  if (parsed.protocol === "ws:" && parsed.hostname === "127.0.0.1" && parsed.port) {
    return `${parsed.protocol}//${parsed.host}`
  }
  throw new Error(`Desktop localKernel relayUrl must use wss:// or loopback ws://127.0.0.1:<port> (got ${localKernel.relayUrl})`)
}

/** Builds the frozen desktop host attestation and local host bridges inline script injected ONLY into the attested Desktop shell document. */
export function buildAttestationScript(
  attestation: DesktopAttestation,
  devFolderBasePath?: string,
  openWithPath?: string,
  relayBridgePath?: string,
): string {
  const payload = JSON.stringify({
    kind: attestation.kind,
    containment: attestation.containment,
    loopbackPort: attestation.loopbackPort,
    controlPlane: attestation.controlPlane,
    ...(attestation.localKernel ? { localKernel: attestation.localKernel } : {}),
  })
  const localFlag = attestation.controlPlane === "local"
    ? `if(typeof document!=="undefined"&&document.documentElement)document.documentElement.dataset.charioxDesktopLocal="1";`
    : ""
  const hostDef = `"use strict";Object.defineProperty(globalThis,"__charioxDesktopHost",{value:Object.freeze(${payload}),writable:false,configurable:false,enumerable:false});${localFlag}`
  const devBridge = devFolderBasePath
    ? `(()=>{const B=${JSON.stringify(devFolderBasePath)};const post=async(p,body,fallback)=>{const r=await fetch(B+p,{method:"POST",credentials:"same-origin",headers:{"content-type":"application/json"},body:JSON.stringify(body)});const j=await r.json().catch(()=>({}));if(!r.ok)throw new Error(j.error||fallback);return j};const pack=d=>post("/pack",{directory:d},"Failed to pack App folder");const readSignedPackage=p=>post("/read-package",{path:p},"Failed to read signed .cxapp package");const watch=(d,onPush,onError)=>{let closed=false,id=null,es=null,busy=false,pending=null;const notifyErr=(err,fatal)=>{if(typeof onError==="function")onError(err instanceof Error?err:new Error(String(err)),{fatal})};const drain=async()=>{if(busy)return;busy=true;try{while(!closed&&pending){const n=pending;pending=null;await onPush(n)}}finally{busy=false;if(!closed&&pending)void drain()}};const stop=()=>{if(closed)return;closed=true;pending=null;if(es){es.close();es=null}if(id){const wid=id;id=null;void fetch(B+"/watch?id="+encodeURIComponent(wid),{method:"DELETE",credentials:"same-origin"}).catch(()=>{})}};const ready=fetch(B+"/watch",{method:"POST",credentials:"same-origin",headers:{"content-type":"application/json"},body:JSON.stringify({directory:d})}).then(async r=>{const j=await r.json().catch(()=>({}));if(!r.ok||!j.watchId){if(j.watchId&&closed)void fetch(B+"/watch?id="+encodeURIComponent(j.watchId),{method:"DELETE",credentials:"same-origin"}).catch(()=>{});const err=new Error(j.error||"Failed to watch App folder");if(!closed)notifyErr(err,true);throw err}if(closed){void fetch(B+"/watch?id="+encodeURIComponent(j.watchId),{method:"DELETE",credentials:"same-origin"}).catch(()=>{});return}id=j.watchId;es=new EventSource(B+"/watch?id="+encodeURIComponent(id));es.addEventListener("push",e=>{if(closed)return;try{pending=JSON.parse(e.data);void drain()}catch{}});es.addEventListener("pack-error",e=>{if(closed)return;let msg="Failed to pack watched App folder";try{const j=JSON.parse(e.data);if(j&&typeof j.message==="string")msg=j.message}catch{}notifyErr(new Error(msg),false)});es.addEventListener("fatal-error",e=>{if(closed)return;let msg="App folder watch stopped due to a watcher error";try{const j=JSON.parse(e.data);if(j&&typeof j.message==="string")msg=j.message}catch{}stop();notifyErr(new Error(msg),true)});es.onerror=()=>{if(closed)return;stop();notifyErr(new Error("App folder watch stream closed"),true)}},err=>{const e=err instanceof Error?err:new Error(String(err));if(!closed)notifyErr(e,true);throw e});ready.catch(()=>{});return{ready,close:stop}};Object.defineProperty(globalThis,"__charioxDesktopDevFolder",{value:Object.freeze({pack,readSignedPackage,watch}),writable:false,configurable:false,enumerable:false});})();`
    : ""
  const openWithBridge = openWithPath
    ? `(()=>{const U=${JSON.stringify(openWithPath)};const toFile=f=>{const b=atob(f.bodyBase64||"");const u=new Uint8Array(b.length);for(let i=0;i<b.length;i++)u[i]=b.charCodeAt(i);return new File([u],f.name,{type:f.mimeType||"application/octet-stream"})};const consume=async id=>{if(!id)return false;try{const r=await fetch(U+"?id="+encodeURIComponent(id),{method:"DELETE",credentials:"same-origin"});return r.ok}catch{return false}};const subscribe=(fn,onSnapshot)=>{const es=new EventSource(U);es.addEventListener("open-with-snapshot",e=>{if(typeof onSnapshot!=="function")return;try{const d=JSON.parse(e.data);if(d&&Array.isArray(d.pendingIds))onSnapshot(d.pendingIds)}catch{}});es.addEventListener("open-with",e=>{try{const d=JSON.parse(e.data);if(!d||!d.installationId||!Array.isArray(d.files))return;fn({deliveryId:d.deliveryId,installationId:d.installationId,targetWindowId:d.targetWindowId,files:d.files.map(toFile)})}catch{}});return()=>es.close()};Object.defineProperty(globalThis,"__charioxDesktopOpenWith",{value:Object.freeze({subscribe,consume}),writable:false,configurable:false,enumerable:false});})();`
    : ""
  const relayBridge = relayBridgePath
    ? `(()=>{const P=${JSON.stringify(relayBridgePath)};const NativeWS=globalThis.WebSocket;if(typeof NativeWS!=="function")return;const isLoop=h=>h==="127.0.0.1"||h==="localhost"||h==="[::1]"||h==="::1";function DesktopRelayWebSocket(url,protocols){let next=url;try{const parsed=new URL(String(url),location.href);if(parsed.protocol==="wss:"&&!isLoop(parsed.hostname)){next=location.origin.replace(/^http/,"ws")+P+"?target="+encodeURIComponent(parsed.href)}}catch(err){void err}return protocols===undefined?new NativeWS(next):new NativeWS(next,protocols)}DesktopRelayWebSocket.prototype=NativeWS.prototype;Object.setPrototypeOf(DesktopRelayWebSocket,NativeWS);Object.defineProperty(globalThis,"WebSocket",{value:DesktopRelayWebSocket,writable:false,configurable:false,enumerable:true});})();`
    : ""
  return hostDef + devBridge + openWithBridge + relayBridge
}

/** Injects the desktop attestation script right after `<head>` (or at document start) so it runs before any module script. */
export function injectDesktopAttestation(
  html: string,
  attestation: DesktopAttestation,
  devFolderBasePath?: string,
  openWithPath?: string,
  relayBridgePath?: string,
): string {
  const tag = `<script data-chariox-document-script="desktop-attestation">${buildAttestationScript(attestation, devFolderBasePath, openWithPath, relayBridgePath)}</script>`
  if (/<head[^>]*>/i.test(html)) {
    return html.replace(/<head([^>]*)>/i, `<head$1>\n    ${tag}`)
  }
  return `${tag}\n${html}`
}

/** Computes CSP script-src SHA-256 hashes for all build-owned `data-chariox-document-script` inline scripts. */
export function computeDocumentCsp(html: string, extraConnectOrigins: readonly string[] = []): string {
  const scripts = [...html.matchAll(/<script data-chariox-document-script="[a-z-]+">([\s\S]*?)<\/script>/g)]
  const hashes = scripts.map(match => scriptSha256(match[1]!))
  const scriptSrc = ["'self'", ...hashes].join(" ")
  const connectSrc = [...new Set(["'self'", "wss:", "https:", ...extraConnectOrigins])].join(" ")
  return [
    "default-src 'self'",
    `script-src ${scriptSrc}`,
    "style-src 'self' 'unsafe-inline'",
    "img-src 'self' data: blob:",
    "font-src 'self' data: blob:",
    "media-src 'self' blob: data:",
    `connect-src ${connectSrc}`,
    "frame-src 'self' blob:",
    "object-src 'none'",
    "base-uri 'none'",
    "form-action 'self'",
    "frame-ancestors 'none'",
  ].join("; ")
}

/** Extracts the build-owned `HOST_CSP` from `host.html` exactly like `apps/api/src/http/app-view-host-response.ts`. */
export function extractAppViewHostCsp(html: string): string | null {
  const match = /^<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="([^"]+)">/.exec(html)
  return match?.[1] ?? null
}

function setCommonSecurityHeaders(response: ServerResponse): void {
  response.setHeader("Cache-Control", "no-store")
  response.setHeader("X-Content-Type-Options", "nosniff")
  response.setHeader("X-DNS-Prefetch-Control", "off")
  response.setHeader("Referrer-Policy", "no-referrer")
  response.setHeader("Cross-Origin-Resource-Policy", "same-origin")
}

function sendPlain(response: ServerResponse, status: number, body: string): void {
  response.statusCode = status
  setCommonSecurityHeaders(response)
  response.setHeader("Content-Type", "text/plain; charset=utf-8")
  response.end(body)
}

function hasTraversalSegment(rawPath: string): boolean {
  if (rawPath.includes("\0") || rawPath.includes("\\")) return true
  if (/(?:^|\/)\.\.(?:\/|$)/.test(rawPath)) return true
  let decoded = rawPath
  for (let pass = 0; pass < 2; pass++) {
    try {
      decoded = decodeURIComponent(decoded)
    } catch {
      return true
    }
    if (decoded.includes("\0") || decoded.includes("\\") || /(?:^|\/)\.\.(?:\/|$)/.test(decoded)) {
      return true
    }
  }
  return false
}

function safeResolveAsset(webDistRoot: string, rawPath: string): string | null {
  if (hasTraversalSegment(rawPath)) return null
  let decoded: string
  try {
    decoded = decodeURIComponent(rawPath)
  } catch {
    return null
  }
  const relativePath = decoded.replace(/^\/+/, "")
  const candidate = resolve(webDistRoot, relativePath)
  const rel = relative(webDistRoot, candidate)
  if (rel.startsWith("..") || isAbsolute(rel)) return null
  return candidate
}

function validateHostAndOrigin(
  request: IncomingMessage,
  expectedHost: string,
  expectedOrigin: string,
  allowNullOrigin: boolean,
): string | null {
  const host = request.headers.host
  if (typeof host !== "string" || host !== expectedHost) {
    return "Invalid Host header"
  }
  const origin = request.headers.origin
  if (origin !== undefined && origin !== expectedOrigin && !(allowNullOrigin && origin === "null")) {
    return "Invalid Origin header"
  }
  return null
}

function sendJson(response: ServerResponse, status: number, payload: unknown): void {
  response.statusCode = status
  setCommonSecurityHeaders(response)
  response.setHeader("Content-Type", "application/json; charset=utf-8")
  response.end(JSON.stringify(payload))
}

async function readJsonBody(request: IncomingMessage, maxBytes = 16 * 1024): Promise<Record<string, unknown>> {
  const chunks: Buffer[] = []
  let total = 0
  for await (const chunk of request) {
    const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)
    total += buf.length
    if (total > maxBytes) throw new Error("Request body exceeds size limit")
    chunks.push(buf)
  }
  const parsed = JSON.parse(Buffer.concat(chunks, total).toString("utf8") || "{}") as unknown
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) throw new Error("Expected JSON object")
  return parsed as Record<string, unknown>
}

export async function startDesktopLoopbackServer(options: DesktopLoopbackServerOptions): Promise<DesktopLoopbackServer> {
  const webDistRoot = resolve(options.webDistRoot)
  const launchNonce = options.launchNonce ?? randomBytes(32).toString("base64url")
  const controlToken = randomBytes(32).toString("base64url")
  const activeControlChallenges = new Map<string, { readonly socket: IncomingMessage["socket"]; readonly expiresAt: number }>()
  const extraConnectOrigin = validateLocalKernelConnectOrigin(options.localKernel)
  const attestedConnectOrigins = [
    ...attestedDesktopLoopbackWsOrigins,
    ...(extraConnectOrigin ? [extraConnectOrigin] : []),
  ]
  const instanceId = randomBytes(16).toString("hex")
  const terminalPath = `${DESKTOP_TERMINAL_PATH}/desktop-${instanceId}`
  const devFolderBasePath = `${terminalPath}/dev-folder`
  const openWithPath = `${terminalPath}/open-with`
  const relayBridgePath = `${terminalPath}/relay-bridge`
  const activeBridgeSockets = new Set<Duplex>()
  const sessionCookieName = `${DESKTOP_SESSION_COOKIE}_${instanceId.slice(0, 8)}`
  let nonceConsumed = false
  let desktopSessionToken: string | null = null
  let boundPort = options.port ?? 0

  const pendingOpenWith = new Map<string, DesktopOpenWithDelivery>()
  const openWithStreams = new Set<ServerResponse>()
  const dispatchOpenWith: DesktopLoopbackServer["dispatchOpenWith"] = event => {
    const deliveryId = randomBytes(16).toString("hex")
    const delivery: DesktopOpenWithDelivery = {
      deliveryId,
      installationId: event.installationId,
      ...(event.targetWindowId ? { targetWindowId: event.targetWindowId } : {}),
      files: event.files,
    }
    pendingOpenWith.set(deliveryId, delivery)
    for (const stream of openWithStreams) {
      if (!stream.writableEnded) {
        stream.write(`event: open-with\ndata: ${JSON.stringify(delivery)}\n\n`)
      }
    }
    return deliveryId
  }

  interface ActiveWatch {
    readonly watcher: DevFolderWatcher
    stream: ServerResponse | null
    readonly pending: DevPackBundle[]
    readonly pendingEvents: { readonly event: "pack-error" | "fatal-error"; readonly message: string }[]
    fatalClosed: boolean
  }
  const activeWatches = new Map<string, ActiveWatch>()
  const stopWatch = (watchId: string) => {
    const entry = activeWatches.get(watchId)
    if (!entry) return
    activeWatches.delete(watchId)
    entry.watcher.close()
    if (entry.stream && !entry.stream.writableEnded) entry.stream.end()
  }

  const server = createServer(async (request, response) => {
    try {
      const expectedHost = `127.0.0.1:${boundPort}`
      const expectedOrigin = `http://${expectedHost}`
      const rawUrl = request.url ?? "/"
      const rawPathOnly = rawUrl.split("?")[0] ?? "/"

      options.onRequest?.({
        method: request.method ?? "GET",
        pathname: rawPathOnly,
        ...(typeof request.headers.host === "string" ? { host: request.headers.host } : {}),
        ...(typeof request.headers.origin === "string" ? { origin: request.headers.origin } : {}),
      })

      const isLaunchPost = request.method === "POST" && rawPathOnly === DESKTOP_LAUNCH_PATH
      // `file://` bootstrap HTML sends `Origin: null` when posting the one-use CSPRNG nonce.
      // Every other route rejects `Origin: null` unconditionally.
      const headerProblem = validateHostAndOrigin(request, expectedHost, expectedOrigin, isLaunchPost)
      if (headerProblem) {
        sendPlain(response, 403, headerProblem)
        return
      }

      if (hasTraversalSegment(rawPathOnly)) {
        sendPlain(response, 403, "Invalid path")
        return
      }

      const parsedUrl = new URL(rawUrl, expectedOrigin)
      const pathname = parsedUrl.pathname

      // 0a-control-1. Step 1 of mutual HMAC-SHA256 authentication: prove this listener owns `controlToken`
      // BEFORE the CLI reads or transmits any credentials or file bytes.
      if (pathname === DESKTOP_CONTROL_CHALLENGE_PATH) {
        if (request.method !== "POST") {
          sendPlain(response, 405, "Method not allowed")
          return
        }
        if (request.headers.origin !== undefined) {
          sendJson(response, 403, { error: "Origin header is not allowed on Desktop control endpoint" })
          return
        }
        let body: Record<string, unknown>
        try {
          body = await readJsonBody(request, 2048)
        } catch {
          sendJson(response, 400, { error: "Invalid challenge payload" })
          return
        }
        const clientNonce = typeof body.clientNonce === "string" ? body.clientNonce.trim() : ""
        if (clientNonce.length < 16 || clientNonce.length > 128) {
          sendJson(response, 400, { error: "Invalid clientNonce" })
          return
        }
        const serverNonce = randomBytes(32).toString("hex")
        const socket = request.socket
        activeControlChallenges.set(serverNonce, { socket, expiresAt: Date.now() + 10_000 })
        socket.once("close", () => { activeControlChallenges.delete(serverNonce) })
        const hostProof = computeDesktopHostChallengeProof(controlToken, clientNonce, serverNonce)
        sendJson(response, 200, { serverNonce, hostProof })
        return
      }

      // 0a-control-2. Step 2 of mutual HMAC-SHA256 authentication: socket-bound one-use serverNonce +
      // HMAC-signed payload (controlToken never crosses the wire; strictly non-browser).
      if (pathname === DESKTOP_CONTROL_OPEN_WITH_PATH) {
        if (request.method !== "POST") {
          sendPlain(response, 405, "Method not allowed")
          return
        }
        // Reject any browser Origin header so web pages can never target the CLI control endpoint.
        if (request.headers.origin !== undefined) {
          sendJson(response, 403, { error: "Origin header is not allowed on Desktop control endpoint" })
          return
        }
        const rawNonce = request.headers["x-chariox-control-nonce"]
        const rawProof = request.headers["x-chariox-control-proof"]
        const serverNonce = typeof rawNonce === "string" ? rawNonce.trim() : ""
        const suppliedProof = typeof rawProof === "string" ? rawProof.trim() : ""
        const challenge = serverNonce ? activeControlChallenges.get(serverNonce) : undefined
        if (serverNonce) activeControlChallenges.delete(serverNonce)
        if (!challenge || challenge.socket !== request.socket || Date.now() > challenge.expiresAt || !suppliedProof) {
          sendJson(response, 403, { error: "Missing, expired, or unbound Desktop control challenge" })
          return
        }
        const rawBody = await readBoundedBody(request, MAX_OPEN_WITH_CONTROL_BODY_BYTES)
        if (rawBody === null) {
          sendJson(response, 413, { error: "Open With payload too large" })
          return
        }
        const bodyHash = createHash("sha256").update(rawBody, "utf8").digest("hex")
        const expectedProof = computeDesktopCliRequestProof(controlToken, serverNonce, bodyHash)
        if (!constantTimeEquals(suppliedProof, expectedProof)) {
          sendJson(response, 403, { error: "Invalid Desktop control proof" })
          return
        }
        let body: Record<string, unknown>
        try {
          const parsed = JSON.parse(rawBody) as unknown
          if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) throw new Error("Expected JSON object")
          body = parsed as Record<string, unknown>
        } catch {
          sendJson(response, 400, { error: "Invalid JSON payload" })
          return
        }
        const installationId = typeof body.installationId === "string" ? body.installationId.trim() : ""
        const targetWindowId = typeof body.targetWindowId === "string" && body.targetWindowId.trim() ? body.targetWindowId.trim() : undefined
        const rawFiles = Array.isArray(body.files) ? body.files : []
        if (!installationId || rawFiles.length === 0 || rawFiles.length > 8) {
          sendJson(response, 400, { error: "installationId and 1..8 files are required" })
          return
        }
        const files: DesktopOpenWithFile[] = []
        for (const item of rawFiles) {
          if (!item || typeof item !== "object" || Array.isArray(item)) {
            sendJson(response, 400, { error: "Invalid file entry" })
            return
          }
          const rec = item as Record<string, unknown>
          const name = typeof rec.name === "string" ? rec.name.trim() : ""
          const bodyBase64 = typeof rec.bodyBase64 === "string" ? rec.bodyBase64 : ""
          const mimeType = typeof rec.mimeType === "string" && rec.mimeType.trim() ? rec.mimeType.trim() : undefined
          if (!name || name.includes("/") || name.includes("\\") || name === "." || name === "..") {
            sendJson(response, 400, { error: "File name must be a safe basename" })
            return
          }
          files.push({ name, bodyBase64, ...(mimeType ? { mimeType } : {}) })
        }
        const deliveryId = dispatchOpenWith({
          installationId,
          files,
          ...(targetWindowId ? { targetWindowId } : {}),
        })
        sendJson(response, 200, { queued: true, deliveryId })
        return
      }

      // 0a. Authenticated consume-once OS Open-With file handoff stream (`GET` SSE + `DELETE` consume ack).
      if (pathname === openWithPath) {
        const cookieToken = readCookieValue(request, sessionCookieName)
        const hasValidSession = desktopSessionToken !== null && cookieToken !== null && constantTimeEquals(cookieToken, desktopSessionToken)
        if (!hasValidSession) {
          sendJson(response, 403, { error: "Desktop session authentication required" })
          return
        }
        if (request.method === "GET") {
          response.statusCode = 200
          setCommonSecurityHeaders(response)
          response.setHeader("Content-Type", "text/event-stream; charset=utf-8")
          response.setHeader("Connection", "keep-alive")
          openWithStreams.add(response)
          response.write(": connected\n\n")
          response.write(`event: open-with-snapshot\ndata: ${JSON.stringify({ pendingIds: [...pendingOpenWith.keys()] })}\n\n`)
          for (const delivery of pendingOpenWith.values()) {
            response.write(`event: open-with\ndata: ${JSON.stringify(delivery)}\n\n`)
          }
          request.once("close", () => { openWithStreams.delete(response) })
          return
        }
        if (request.method === "DELETE") {
          if (request.headers.origin !== undefined && request.headers.origin !== expectedOrigin) {
            sendJson(response, 403, { error: "Invalid Origin header" })
            return
          }
          const deliveryId = parsedUrl.searchParams.get("id") ?? ""
          const deleted = pendingOpenWith.delete(deliveryId)
          sendJson(response, 200, { consumed: deleted })
          return
        }
        sendPlain(response, 405, "Method not allowed")
        return
      }

      // 0b. Authenticated local developer-folder pack/read-package/watch endpoints (local filesystem only; zero sockets/proxying).
      if (pathname === `${devFolderBasePath}/pack` || pathname === `${devFolderBasePath}/read-package` || pathname === `${devFolderBasePath}/watch`) {
        const cookieToken = readCookieValue(request, sessionCookieName)
        const hasValidSession = desktopSessionToken !== null && cookieToken !== null && constantTimeEquals(cookieToken, desktopSessionToken)
        if (!hasValidSession) {
          sendJson(response, 403, { error: "Desktop session authentication required" })
          return
        }
        if (pathname === `${devFolderBasePath}/pack` || pathname === `${devFolderBasePath}/read-package`) {
          if (request.method !== "POST") {
            sendPlain(response, 405, "Method not allowed")
            return
          }
          if (request.headers.origin !== expectedOrigin) {
            sendJson(response, 403, { error: "Invalid Origin header" })
            return
          }
          try {
            const body = await readJsonBody(request)
            if (pathname === `${devFolderBasePath}/read-package`) {
              const packagePath = typeof body.path === "string" ? body.path.trim() : ""
              if (!packagePath) {
                sendJson(response, 400, { error: "path is required" })
                return
              }
              const signedPkg = await readSignedCxappPackage(packagePath)
              sendJson(response, 200, signedPkg)
            } else {
              const directory = typeof body.directory === "string" ? body.directory.trim() : ""
              if (!directory) {
                sendJson(response, 400, { error: "directory is required" })
                return
              }
              const packed = await packDevFolder(directory)
              sendJson(response, 200, packed)
            }
          } catch (error) {
            sendJson(response, 400, { error: error instanceof Error ? error.message : String(error) })
          }
          return
        }
        // `${devFolderBasePath}/watch`
        if (request.method === "POST") {
          if (request.headers.origin !== expectedOrigin) {
            sendJson(response, 403, { error: "Invalid Origin header" })
            return
          }
          try {
            const body = await readJsonBody(request)
            const directory = typeof body.directory === "string" ? body.directory.trim() : ""
            if (!directory) {
              sendJson(response, 400, { error: "directory is required" })
              return
            }
            const verifiedDir = await validateWatchDirectory(directory)
            const watchId = randomBytes(16).toString("hex")
            const record: ActiveWatch = {
              watcher: null as unknown as DevFolderWatcher,
              stream: null,
              pending: [],
              pendingEvents: [],
              fatalClosed: false,
            }
            const watcher = watchDevFolder({
              directory: verifiedDir,
              onPush: async packed => {
                if (record.stream && !record.stream.writableEnded) {
                  record.stream.write(`event: push\ndata: ${JSON.stringify(packed)}\n\n`)
                } else {
                  // Coalesce pending saves before SSE connects so the final save is never dropped.
                  record.pending.splice(0, record.pending.length, packed)
                }
              },
              onError: (error, info) => {
                const eventName = info?.fatal ? "fatal-error" : "pack-error"
                const payload = `event: ${eventName}\ndata: ${JSON.stringify({ message: error.message })}\n\n`
                if (record.stream && !record.stream.writableEnded) {
                  record.stream.write(payload)
                  if (info?.fatal) stopWatch(watchId)
                } else {
                  record.pendingEvents.push({ event: eventName, message: error.message })
                  if (info?.fatal) {
                    record.fatalClosed = true
                    record.watcher.close()
                  }
                }
              },
            })
            ;(record as { watcher: DevFolderWatcher }).watcher = watcher
            activeWatches.set(watchId, record)
            sendJson(response, 200, { watchId })
          } catch (error) {
            sendJson(response, 400, { error: error instanceof Error ? error.message : String(error) })
          }
          return
        }
        if (request.method === "GET") {
          const watchId = parsedUrl.searchParams.get("id") ?? ""
          const entry = activeWatches.get(watchId)
          if (!entry) {
            sendPlain(response, 404, "Watch not found")
            return
          }
          response.statusCode = 200
          setCommonSecurityHeaders(response)
          response.setHeader("Content-Type", "text/event-stream; charset=utf-8")
          response.setHeader("Connection", "keep-alive")
          entry.stream = response
          response.write(": connected\n\n")
          for (const queued of entry.pending.splice(0)) {
            response.write(`event: push\ndata: ${JSON.stringify(queued)}\n\n`)
          }
          for (const evt of entry.pendingEvents.splice(0)) {
            response.write(`event: ${evt.event}\ndata: ${JSON.stringify({ message: evt.message })}\n\n`)
          }
          if (entry.fatalClosed) {
            stopWatch(watchId)
            return
          }
          request.once("close", () => { stopWatch(watchId) })
          return
        }
        if (request.method === "DELETE") {
          if (request.headers.origin !== undefined && request.headers.origin !== expectedOrigin) {
            sendJson(response, 403, { error: "Invalid Origin header" })
            return
          }
          const watchId = parsedUrl.searchParams.get("id") ?? ""
          stopWatch(watchId)
          sendJson(response, 200, { stopped: true })
          return
        }
        sendPlain(response, 405, "Method not allowed")
        return
      }

      // 1. One-use launch nonce exchange via POST body ONLY (never query-string GET, so no credential
      //    ever appears in Chromium argv, URLs, or history). Sets an HttpOnly SameSite=Strict cookie
      //    scoped strictly to this instance's unguessable terminalPath and performs a same-origin
      //    `window.location.replace` so Chromium sends the SameSite=Strict cookie on the terminal load.
      if (pathname === DESKTOP_LAUNCH_PATH) {
        if (request.method !== "POST") {
          sendPlain(response, 405, "Method not allowed")
          return
        }
        const rawBody = await readBoundedBody(request, MAX_LAUNCH_BODY_BYTES)
        if (rawBody === null) {
          sendPlain(response, 413, "Launch payload too large")
          return
        }
        const params = new URLSearchParams(rawBody)
        const suppliedNonce = params.get("nonce") ?? ""
        if (nonceConsumed || !suppliedNonce || !constantTimeEquals(suppliedNonce, launchNonce)) {
          sendPlain(response, 403, "Invalid or already-used Desktop launch nonce")
          return
        }
        nonceConsumed = true
        desktopSessionToken = randomBytes(32).toString("base64url")
        options.onNonceConsumed?.()
        const launchScript = `window.location.replace(${JSON.stringify(terminalPath)});`
        const launchHtml = `<!doctype html><html><head><meta charset="utf-8"><script data-chariox-document-script="desktop-launch">${launchScript}</script></head><body></body></html>`
        response.statusCode = 200
        setCommonSecurityHeaders(response)
        response.setHeader("Content-Type", "text/html; charset=utf-8")
        response.setHeader("Content-Security-Policy", computeDocumentCsp(launchHtml))
        response.setHeader("Set-Cookie", `${sessionCookieName}=${desktopSessionToken}; HttpOnly; SameSite=Strict; Path=${terminalPath}`)
        response.end(launchHtml)
        return
      }

      if (request.method !== "GET" && request.method !== "HEAD") {
        sendPlain(response, 405, "Method not allowed")
        return
      }

      // Relative standalone assets (`./assets/...`) requested from `/terminal/desktop-<nonce>` resolve under `/terminal/assets/...`.
      const assetPathname = pathname.startsWith("/terminal/assets/") ? pathname.slice("/terminal".length) : pathname

      // 2. App View static hosts (`/assets/app-view-host/{host,trusted-host}.html` and `/assets/visual-host/host.html`):
      //    Exact parity with Cloud API (`app-view-host-response.ts`), NEVER injecting desktop attestation.
      if (assetPathname === APP_VIEW_HOST_PATH || assetPathname === TRUSTED_APP_VIEW_HOST_PATH || assetPathname === VISUAL_HOST_PATH) {
        const hostPath = safeResolveAsset(webDistRoot, assetPathname)
        if (!hostPath) {
          sendPlain(response, 404, "Not found")
          return
        }
        const html = await readFile(hostPath, "utf8")
        const policy = extractAppViewHostCsp(html)
        if (!policy) {
          sendPlain(response, 500, "App host policy is missing")
          return
        }
        response.statusCode = 200
        setCommonSecurityHeaders(response)
        response.setHeader("Content-Type", "text/html; charset=utf-8")
        response.setHeader("Content-Security-Policy", `${policy}; frame-ancestors 'self'`)
        response.setHeader("Cross-Origin-Embedder-Policy", "require-corp")
        response.end(request.method === "HEAD" ? undefined : html)
        return
      }

      // 3. Built static assets (strictly confined inside `webDistRoot`).
      const resolvedPath = safeResolveAsset(webDistRoot, assetPathname === "/" ? "/index.html" : assetPathname)
      if (!resolvedPath) {
        sendPlain(response, 403, "Invalid path")
        return
      }

      let targetPath = resolvedPath
      let isFile = false
      try {
        isFile = (await stat(targetPath)).isFile()
      } catch {
        isFile = false
      }

      if (!isFile) {
        const allowFallback = !staticAssetPrefixes.some(prefix => assetPathname.startsWith(prefix)) && !pathname.startsWith("/desktop/")
        if (!allowFallback) {
          sendPlain(response, 404, "Not found")
          return
        }
        targetPath = resolve(webDistRoot, "index.html")
      }

      const extension = extname(targetPath)
      const bytes = await readFile(targetPath)
      response.statusCode = 200
      setCommonSecurityHeaders(response)
      response.setHeader("Content-Type", contentTypes[extension] ?? "application/octet-stream")
      if (extension === ".html") {
        // Inject desktop attestation STRICTLY on this instance's exact Desktop terminal entry route (`terminalPath`)
        // when the request carries this instance's valid HttpOnly path-scoped session cookie.
        const cookieToken = readCookieValue(request, sessionCookieName)
        const hasValidSession = desktopSessionToken !== null && cookieToken !== null && constantTimeEquals(cookieToken, desktopSessionToken)
        const rawHtml = bytes.toString("utf8")
        const isAttestedEntry = hasValidSession && pathname === terminalPath
        const containment: DesktopContainmentMode = options.containment ?? "av1-restricted-chromium"
        const htmlText = isAttestedEntry
          ? injectDesktopAttestation(rawHtml, {
            kind: "chariox-desktop",
            containment,
            loopbackPort: boundPort,
            controlPlane: "local",
            ...(options.localKernel ? { localKernel: options.localKernel } : {}),
          }, devFolderBasePath, openWithPath, relayBridgePath)
          : rawHtml
        response.setHeader("Content-Security-Policy", computeDocumentCsp(htmlText, isAttestedEntry ? attestedConnectOrigins : []))
        response.setHeader("Cross-Origin-Opener-Policy", "same-origin")
        response.setHeader("Cross-Origin-Embedder-Policy", "require-corp")
        response.end(request.method === "HEAD" ? undefined : htmlText)
        return
      }
      response.end(request.method === "HEAD" ? undefined : bytes)
    } catch (error) {
      if (response.headersSent) {
        response.destroy(error instanceof Error ? error : undefined)
        return
      }
      const missing = typeof error === "object" && error !== null && (error as NodeJS.ErrnoException).code === "ENOENT"
      sendPlain(response, missing ? 404 : 500, missing ? "Not found" : "Internal server error")
    }
  })

  const rejectUpgrade = (socket: Duplex, status: number, message: string): void => {
    try {
      socket.end(`HTTP/1.1 ${status} ${message}\r\nConnection: close\r\n\r\n`)
    } catch { /* socket may already be closed before rejection writes */ }
    socket.destroy()
  }

  server.on("upgrade", (request, clientSocket, head) => {
    const expectedHost = `127.0.0.1:${boundPort}`
    const expectedOrigin = `http://${expectedHost}`
    if (request.headers.host !== expectedHost || request.headers.origin !== expectedOrigin) {
      rejectUpgrade(clientSocket, 403, "Forbidden")
      return
    }
    const cookieToken = readCookieValue(request, sessionCookieName)
    if (desktopSessionToken === null || cookieToken === null || !constantTimeEquals(cookieToken, desktopSessionToken)) {
      rejectUpgrade(clientSocket, 403, "Forbidden")
      return
    }
    let parsedReq: URL
    try {
      parsedReq = new URL(request.url ?? "/", expectedOrigin)
    } catch {
      rejectUpgrade(clientSocket, 400, "Bad Request")
      return
    }
    if (parsedReq.pathname !== relayBridgePath) {
      rejectUpgrade(clientSocket, 404, "Not Found")
      return
    }
    const rawTarget = parsedReq.searchParams.get("target")
    if (!rawTarget) {
      rejectUpgrade(clientSocket, 400, "Bad Request")
      return
    }
    let target: URL
    try {
      target = new URL(rawTarget)
    } catch {
      rejectUpgrade(clientSocket, 400, "Bad Request")
      return
    }
    const isLoopbackHost = target.hostname === "127.0.0.1" || target.hostname === "localhost" || target.hostname === "::1" || target.hostname === "[::1]"
    if (target.protocol !== "wss:" || !target.hostname || isLoopbackHost || target.username || target.password || /[\r\n\s]/.test(target.href)) {
      rejectUpgrade(clientSocket, 400, "Bad Request")
      return
    }
    const wsKey = request.headers["sec-websocket-key"]
    const wsProtoHeader = request.headers["sec-websocket-protocol"]
    if (typeof wsKey !== "string" || !/^[A-Za-z0-9+/=]{16,64}$/.test(wsKey) || typeof wsProtoHeader !== "string") {
      rejectUpgrade(clientSocket, 400, "Bad Request")
      return
    }
    const protos = wsProtoHeader.split(",").map(p => p.trim()).filter(Boolean)
    if (protos.length === 0 || !protos.every(p => /^chariox-relay-[a-z0-9._-]+$/i.test(p))) {
      rejectUpgrade(clientSocket, 403, "Forbidden")
      return
    }

    let upstream: Duplex
    try {
      upstream = options.connectRelayBridgeSocket
        ? options.connectRelayBridgeSocket(target)
        : connectTls({
          host: target.hostname,
          port: Number(target.port || "443"),
          servername: target.hostname,
          rejectUnauthorized: true,
        })
    } catch {
      rejectUpgrade(clientSocket, 502, "Bad Gateway")
      return
    }

    activeBridgeSockets.add(clientSocket)
    activeBridgeSockets.add(upstream)
    const cleanup = () => {
      activeBridgeSockets.delete(clientSocket)
      activeBridgeSockets.delete(upstream)
      if (!clientSocket.destroyed) clientSocket.destroy()
      if (!upstream.destroyed) upstream.destroy()
    }
    clientSocket.once("error", cleanup)
    clientSocket.once("close", cleanup)
    upstream.once("error", () => {
      if (!clientSocket.destroyed) rejectUpgrade(clientSocket, 502, "Bad Gateway")
      cleanup()
    })
    upstream.once("close", cleanup)

    const targetPath = `${target.pathname || "/"}${target.search}`
    const upgradeLines = [
      `GET ${targetPath} HTTP/1.1`,
      `Host: ${target.host}`,
      "Upgrade: websocket",
      "Connection: Upgrade",
      `Sec-WebSocket-Key: ${wsKey}`,
      "Sec-WebSocket-Version: 13",
      `Sec-WebSocket-Protocol: ${protos.join(", ")}`,
      `Origin: ${expectedOrigin}`,
      "",
      "",
    ].join("\r\n")
    upstream.write(upgradeLines)
    if (head.length > 0) upstream.write(head)
    upstream.pipe(clientSocket)
    clientSocket.pipe(upstream)
  })

  await new Promise<void>((resolveListen, rejectListen) => {
    server.once("error", rejectListen)
    server.listen(boundPort, "127.0.0.1", () => {
      server.removeListener("error", rejectListen)
      const address = server.address() as AddressInfo | null
      if (!address) {
        rejectListen(new Error("Loopback server did not report a bound address"))
        return
      }
      boundPort = address.port
      resolveListen()
    })
  })

  const host = `127.0.0.1:${boundPort}`
  const origin = `http://${host}`
  const containment: DesktopContainmentMode = options.containment ?? "av1-restricted-chromium"
  const attestation: DesktopAttestation = Object.freeze({
    kind: "chariox-desktop",
    containment,
    loopbackPort: boundPort,
    controlPlane: "local",
    ...(options.localKernel ? { localKernel: options.localKernel } : {}),
  })

  return {
    port: boundPort,
    host,
    origin,
    launchNonce,
    launchEndpoint: `${origin}${DESKTOP_LAUNCH_PATH}`,
    controlToken,
    terminalPath,
    relayBridgePath,
    sessionCookieName,
    attestation,
    server,
    dispatchOpenWith,
    close: () => new Promise<void>((resolveClose, rejectClose) => {
      for (const sock of [...activeBridgeSockets]) sock.destroy()
      activeBridgeSockets.clear()
      for (const watchId of [...activeWatches.keys()]) stopWatch(watchId)
      for (const stream of openWithStreams) if (!stream.writableEnded) stream.end()
      openWithStreams.clear()
      pendingOpenWith.clear()
      server.closeAllConnections()
      server.close(error => (error ? rejectClose(error) : resolveClose()))
    }),
  }
}

// Test support: the few Cloud endpoints a kernel started with its owner's profile needs, answered by one loopback server from the local relay's scoped issuer.
// It lets two drill kernels act for one owner (peer agents of other kernels) without a Cloud account. It issues the tokens Cloud's /relay/token issues and
// lists the kernels that reported presence; anything else it refuses by name so a missing endpoint shows up in the drill's notes.
import http from "node:http"
import { randomBytes } from "node:crypto"

// A kernel asking Cloud for a token to look another kernel up (not for its own relay login).
export const isKernelLookup = (pathname, ask) => pathname === "/relay/token" && !!ask.allowedActions?.includes("client.metadata.read")

// `fault(pathname, ask)` may return { code, body } to answer a request as a failing Cloud would.
export async function startOwnerCloud({ token, note, realm, relayPort, onServer, onPresence, onPresenceReport, listTargets = targets => targets, fault = () => null }) {
  const kernels = new Map()
  const machineIdsByCredential = new Map()
  const answer = (res, body, code = 200) => res.writeHead(code, { "content-type": "application/json" }).end(JSON.stringify(body))
  const server = http.createServer((req, res) => {
    let raw = ""
    req.on("data", c => { raw += c })
    req.on("end", () => {
      try {
        const url = new URL(req.url, "http://local")
        const ask = raw ? JSON.parse(raw) : {}
        const injected = fault(url.pathname, ask)
        if (injected) {
          note("owner-cloud-fault", { path: url.pathname, code: injected.code })
          return answer(res, injected.body, injected.code)
        }
        if (req.method === "GET" && url.pathname === "/relay/targets") {
          const targets = listTargets([...kernels.values()].map(k => ({
            daemonId: k.kernelId, machineId: k.machineId, status: k.status ?? "ONLINE", alias: k.alias,
          })), machineIdsByCredential.get(req.headers["x-chariox-kernel-credential"]))
          return targets === null ? answer(res, { error: "directory unavailable" }, 503) : answer(res, { targets })
        }
        if (url.pathname === "/auth/kernel/migrate") {
          kernels.set(ask.kernelId, { kernelId: ask.kernelId, machineId: ask.machineId, thumbprint: ask.publicKeyThumbprint, alias: null })
          note("owner-cloud-migrate", { kernel: ask.kernelId })
          const kernelCredential = `kernel-credential-${randomBytes(8).toString("hex")}`
          machineIdsByCredential.set(kernelCredential, ask.machineId)
          return answer(res, { kernelCredential })
        }
        if (url.pathname === "/kernels/presence") {
          kernels.set(ask.kernelId, { ...kernels.get(ask.kernelId), kernelId: ask.kernelId, machineId: ask.machineId, publicKey: ask.metadata?.relay_public_key, alias: ask.kernelAlias ?? null, status: ask.status })
          const kernel = kernels.get(ask.kernelId)
          onPresence?.({ kernelId: kernel.kernelId, keyThumbprint: kernel.thumbprint, machineId: kernel.machineId })
          onPresenceReport?.({ kernelId: kernel.kernelId, status: ask.status, startedAtMs: ask.metadata?.kernel_started_at_ms })
          return answer(res, {})
        }
        if (req.method === "GET" && url.pathname === "/v1/owner-managed-context-tickets/peers") return answer(res, { peers: [...kernels.values()].filter(k => k.publicKey && k.thumbprint).map(k => ({ targetId: k.kernelId, peer: { relayRealmId: realm, machineId: k.machineId, kernelId: k.kernelId, relayPublicKey: k.publicKey, keyThumbprint: k.thumbprint } })) })
        if (url.pathname === "/kernels/gateway-client") {
          // Cloud lists a kernel's agent gateway among the owner's clients, taking it only from that kernel's own credential.
          if (!machineIdsByCredential.has(ask.kernelCredential)) return answer(res, { error: "unknown kernel credential" }, 403)
          note("owner-cloud-gateway-client", { kernel: ask.kernelId, client: ask.clientId })
          return answer(res, {})
        }
        if (url.pathname === "/relay/token") {
          const actions = ask.allowedActions ?? (ask.subjectKind === "client" ? ["client.connect", "client.metadata.read", "packet.route"] : ["daemon.register", "daemon.heartbeat", "packet.route", "peer.request", "peer.event", "client.metadata.read"])
          note("owner-cloud-token", { subject: ask.subject, kind: ask.subjectKind, actions, bound: !!ask.publicKeyThumbprint, targets: ask.allowedTargets ?? null })
          return answer(res, { token: token(ask.subject, ask.subjectKind, actions, ask.publicKeyThumbprint, ask.allowedTargets), expiresAt: new Date(Date.now() + 7000 * 1000).toISOString() })
        }
        note("owner-cloud-unhandled", { method: req.method, url: req.url, keys: Object.keys(ask) })
        answer(res, { error: "not served by the drill" }, 404)
      } catch (e) { answer(res, { error: String(e.message) }, 400) }
    })
  })
  await new Promise(r => server.listen(0, "127.0.0.1", r))
  server.unref()
  onServer?.(server)
  const profile = { api_url: `http://127.0.0.1:${server.address().port}`, email: "drill@example.invalid", account_id: "drill-account", user_id: "local", account_slug: "drill", realm_id: realm, relay_url: `ws://127.0.0.1:${relayPort}`, issuer_id: realm, machine_id: "machine-drill", machine_credential: randomBytes(16).toString("hex") }
  return { CHARIOX_CLOUD_RELAY_CONFIG_JSON: JSON.stringify(profile) }
}

// A stand-in kernel that registers on the drill's relay without a kernel process: it enrolls with this loopback Cloud
// as a kernel would (migrate, presence with its relay key) and returns the relay token bound to that key.
export async function enrollStandInKernel(apiUrl, { kernelId, machineId, publicKeyBase64, thumbprint, allowedActions }) {
  const post = async (path, body) => {
    const response = await fetch(`${apiUrl}${path}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) })
    if (!response.ok) throw new Error(`${path}: ${response.status}`)
    return response.json()
  }
  await post("/auth/kernel/migrate", { kernelId, machineId, publicKeyThumbprint: thumbprint })
  await post("/kernels/presence", { kernelId, machineId, status: "ONLINE", metadata: { relay_public_key: publicKeyBase64 } })
  const { token } = await post("/relay/token", { subject: kernelId, subjectKind: "kernel", publicKeyThumbprint: thumbprint, allowedActions })
  return token
}

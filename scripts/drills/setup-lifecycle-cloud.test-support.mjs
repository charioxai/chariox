// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Local loopback Cloud, relay, candidate-bundle, and offline model stand-ins for
// scripts/drills/setup-lifecycle.mjs. Everything binds 127.0.0.1 only so the landing
// lifecycle check runs unattended without real Cloud accounts, hosted releases, or API keys.

import { randomBytes } from "node:crypto"
import { createReadStream, lstatSync, realpathSync } from "node:fs"
import http from "node:http"
import { join, resolve, sep } from "node:path"

export function createLoopbackControlPlane() {
  const devices = new Map()
  const credentials = new Map()
  const approvals = []
  const relay = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    fetch(request, server) {
      return server.upgrade(request, { headers: { "x-chariox-registration-challenge": "trial-challenge" } })
        ? undefined
        : new Response("", { status: 404 })
    },
    websocket: {
      message(socket, raw) {
        const frame = JSON.parse(raw)
        if (frame.kind === "daemon_register") {
          socket.send(JSON.stringify({ kind: "daemon_registered" }))
        } else if (frame.kind === "daemon_metadata_query") {
          socket.send(JSON.stringify({
            kind: "daemon_metadata_response",
            request_id: frame.request_id,
            kernels: [],
            machines: [],
            error: null,
          }))
        }
      },
    },
  })
  const cloud = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    async fetch(request) {
      const path = new URL(request.url).pathname
      const text = await request.text()
      let body = {}
      if (text) {
        try {
          body = JSON.parse(text)
        } catch {
          body = {}
        }
      }
      const answer = (status, value) => Response.json(value, { status })
      if (path === "/auth/device/start") {
        const deviceCode = randomBytes(24).toString("hex")
        devices.set(deviceCode, body)
        approvals.push(body.kernelId)
        return answer(201, {
          deviceCode,
          userCode: "TRIAL",
          verificationUrl: `http://127.0.0.1:${cloud.port}/approve`,
          expiresAt: new Date(Date.now() + 60_000).toISOString(),
          intervalSeconds: 1,
        })
      }
      if (path === "/auth/device/poll") {
        const who = devices.get(body.deviceCode)
        if (!who) return answer(401, {})
        devices.delete(body.deviceCode)
        const kernelCredential = randomBytes(32).toString("hex")
        credentials.set(kernelCredential, who.kernelId)
        return answer(200, {
          status: "approved",
          kernelCredential,
          profile: {
            email: "trial@example.test",
            accountId: "account-trial",
            userId: "trial",
            accountSlug: "trial",
            realmId: "trial",
            issuerId: "trial",
            relayUrl: `ws://127.0.0.1:${relay.port}`,
            kernelId: who.kernelId,
            machineId: who.machineId,
            publicKeyThumbprint: who.publicKeyThumbprint,
          },
        })
      }
      if (path === "/relay/token") {
        if (credentials.get(body.kernelCredential) !== body.subject) return answer(401, {})
        const payload = Buffer.from(JSON.stringify({
          exp: Math.floor(Date.now() / 1000) + 600,
          realm_id: "trial",
          aud: `ws://127.0.0.1:${relay.port}/`,
          public_key_thumbprint: body.publicKeyThumbprint,
        })).toString("base64url")
        return answer(200, {
          token: `trial.${payload}.trial`,
          expiresAt: new Date(Date.now() + 600_000).toISOString(),
        })
      }
      if (path === "/kernels/presence") return answer(200, {})
      if (path.startsWith("/relay/targets")) return answer(200, { targets: [] })
      return answer(404, {})
    },
  })
  return {
    apiUrl: `http://127.0.0.1:${cloud.port}`,
    approvals,
    stop() {
      cloud.stop(true)
      relay.stop(true)
    },
  }
}

export async function createLoopbackBundleServer(bundleDir) {
  const realRoot = realpathSync(bundleDir)
  const setupBin = join(realRoot, "chariox-setup")
  let setupStat
  try {
    setupStat = lstatSync(setupBin)
  } catch {
    throw new Error(`--bundle-dir is missing chariox-setup executable: ${setupBin}`)
  }
  if (!setupStat.isFile()) {
    throw new Error(`--bundle-dir chariox-setup is not a regular file: ${setupBin}`)
  }

  const server = http.createServer((req, res) => {
    if (req.method !== "GET" && req.method !== "HEAD") {
      res.writeHead(405)
      res.end()
      return
    }
    let relPath
    try {
      relPath = decodeURIComponent(new URL(req.url ?? "/", "http://127.0.0.1").pathname).replace(/^\/+/, "")
    } catch {
      res.writeHead(400)
      res.end()
      return
    }
    if (!relPath || relPath.split("/").some(seg => seg === "" || seg === "." || seg === "..")) {
      res.writeHead(404)
      res.end()
      return
    }
    const candidate = resolve(realRoot, relPath)
    if (candidate !== realRoot && !candidate.startsWith(`${realRoot}${sep}`)) {
      res.writeHead(403)
      res.end()
      return
    }
    let target
    try {
      target = realpathSync(candidate)
    } catch {
      res.writeHead(404)
      res.end()
      return
    }
    if (target !== realRoot && !target.startsWith(`${realRoot}${sep}`)) {
      res.writeHead(403)
      res.end()
      return
    }
    let st
    try {
      st = lstatSync(target)
    } catch {
      res.writeHead(404)
      res.end()
      return
    }
    if (!st.isFile()) {
      res.writeHead(404)
      res.end()
      return
    }
    res.writeHead(200, { "content-length": String(st.size) })
    if (req.method === "HEAD") {
      res.end()
      return
    }
    createReadStream(target).pipe(res)
  })
  await new Promise((done, fail) => {
    server.once("error", fail)
    server.listen(0, "127.0.0.1", done)
  })
  const address = server.address()
  return {
    releaseBase: `http://127.0.0.1:${address.port}`,
    setupBin,
    stop() {
      server.closeAllConnections?.()
      server.close()
    },
  }
}

function extractTextParts(content) {
  if (typeof content === "string") return [content]
  if (!Array.isArray(content)) return []
  const parts = []
  for (const item of content) {
    if (typeof item === "string") parts.push(item)
    else if (item && typeof item.text === "string") parts.push(item.text)
  }
  return parts
}

export function chooseOfflineModelReply(body) {
  const items = Array.isArray(body?.input)
    ? body.input
    : Array.isArray(body?.messages)
      ? body.messages
      : typeof body?.input === "string"
        ? [{ role: "user", content: body.input }]
        : []
  const systemText = items
    .filter(item => item?.role === "system" || item?.role === "developer")
    .flatMap(item => extractTextParts(item.content))
    .join("\n")
  if (/title generator/i.test(systemText)) {
    return "Trial Room"
  }
  const userTexts = items
    .filter(item => item?.role === "user")
    .flatMap(item => extractTextParts(item.content))
  let remembered = null
  for (const text of userTexts) {
    const match = text.match(/Remember this word:\s*([^\s.,!?]+)/i)
    if (match) remembered = match[1]
  }
  const latest = userTexts.at(-1) ?? ""
  if (/Which word did I ask you to remember/i.test(latest) && remembered) {
    return remembered
  }
  return "OK"
}

export async function createLoopbackModelServer() {
  const requests = []
  const server = http.createServer((req, res) => {
    const url = req.url ?? "/"
    if (req.method === "GET" && url.endsWith("/models")) {
      res.writeHead(200, { "content-type": "application/json" })
      res.end(JSON.stringify({ object: "list", data: [{ id: "gpt-4o-mini", object: "model" }] }))
      return
    }
    const chunks = []
    req.on("data", chunk => chunks.push(chunk))
    req.on("end", () => {
      const raw = Buffer.concat(chunks).toString("utf8")
      let body = {}
      if (raw) {
        try {
          body = JSON.parse(raw)
        } catch {
          body = {}
        }
      }
      const reply = chooseOfflineModelReply(body)
      const model = body.model || "gpt-4o-mini"
      requests.push({ url, model, reply })

      if (url.includes("/responses")) {
        const respId = `resp_${randomBytes(4).toString("hex")}`
        const msgId = `msg_${randomBytes(4).toString("hex")}`
        const output = [{ id: msgId, type: "message", status: "completed", role: "assistant", content: [{ type: "output_text", text: reply, annotations: [] }] }]
        const usage = { input_tokens: 16, output_tokens: 4, total_tokens: 20 }
        if (body.stream === false) {
          res.writeHead(200, { "content-type": "application/json" })
          res.end(JSON.stringify({ id: respId, object: "response", status: "completed", model, output, usage }))
          return
        }
        res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" })
        const events = [
          { type: "response.created", response: { id: respId, object: "response", status: "in_progress", model, output: [] } },
          { type: "response.output_item.added", output_index: 0, item: { id: msgId, type: "message", status: "in_progress", role: "assistant", content: [] } },
          { type: "response.content_part.added", item_id: msgId, output_index: 0, content_index: 0, part: { type: "output_text", text: "", annotations: [] } },
          { type: "response.output_text.delta", item_id: msgId, output_index: 0, content_index: 0, delta: reply },
          { type: "response.output_text.done", item_id: msgId, output_index: 0, content_index: 0, text: reply },
          { type: "response.content_part.done", item_id: msgId, output_index: 0, content_index: 0, part: { type: "output_text", text: reply, annotations: [] } },
          { type: "response.output_item.done", output_index: 0, item: output[0] },
          { type: "response.completed", response: { id: respId, object: "response", status: "completed", model, output, usage } },
        ]
        for (const event of events) {
          res.write(`event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`)
        }
        res.end()
        return
      }

      if (url.includes("/chat/completions")) {
        const cmplId = `chatcmpl_${randomBytes(4).toString("hex")}`
        const created = Math.floor(Date.now() / 1000)
        const usage = { prompt_tokens: 16, completion_tokens: 4, total_tokens: 20 }
        if (body.stream) {
          res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" })
          res.write(`data: ${JSON.stringify({ id: cmplId, object: "chat.completion.chunk", created, model, choices: [{ index: 0, delta: { role: "assistant", content: reply }, finish_reason: null }] })}\n\n`)
          res.write(`data: ${JSON.stringify({ id: cmplId, object: "chat.completion.chunk", created, model, choices: [{ index: 0, delta: {}, finish_reason: "stop" }], usage })}\n\n`)
          res.end("data: [DONE]\n\n")
          return
        }
        res.writeHead(200, { "content-type": "application/json" })
        res.end(JSON.stringify({
          id: cmplId,
          object: "chat.completion",
          created,
          model,
          choices: [{ index: 0, message: { role: "assistant", content: reply }, finish_reason: "stop" }],
          usage,
        }))
        return
      }

      res.writeHead(404, { "content-type": "application/json" })
      res.end(JSON.stringify({ error: { message: `not found: ${url}` } }))
    })
  })
  await new Promise((done, fail) => {
    server.once("error", fail)
    server.listen(0, "127.0.0.1", done)
  })
  const address = server.address()
  return {
    baseUrl: `http://127.0.0.1:${address.port}/v1`,
    model: "openai/gpt-4o-mini",
    requests,
    stop() {
      server.closeAllConnections?.()
      server.close()
    },
  }
}

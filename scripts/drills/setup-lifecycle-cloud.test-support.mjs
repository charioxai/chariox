// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Local loopback Cloud and relay stand-in for scripts/drills/setup-lifecycle.mjs.
// Approves device sign-in on 127.0.0.1 so the landing lifecycle check runs unattended
// without any real Cloud account or interactive sign-in.

import { randomBytes } from "node:crypto"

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

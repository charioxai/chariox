import assert from "node:assert/strict"
import { spawn } from "node:child_process"
import { randomUUID } from "node:crypto"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { createInterface } from "node:readline"
import test from "node:test"
import { fileURLToPath } from "node:url"
import { WebSocketServer, type WebSocket } from "ws"

test("the local Wi-Fi panel answers only its own card and never prints input or kernel diagnostics", async () => {
  const root = await mkdtemp(join(tmpdir(), "kiosk-wifi-"))
  const server = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  const value = randomUUID()
  const ssid = " Test "
  let subscribed: WebSocket | undefined
  let pending: (() => void) | undefined
  let answered = false
  let selected = false
  let matching = ""
  let failure: string | null = null
  let radioOn = true
  try {
    await new Promise<void>(resolve => server.once("listening", resolve))
    const address = server.address()
    assert.ok(address && typeof address === "object")
    await writeFile(join(root, "kernel-test.json"), JSON.stringify({
      schema_version: 1, kernel_id: "kernel-test", machine_id: "phone", host: "127.0.0.1",
      port: address.port, heartbeat_at_ms: Date.now(),
    }))
    server.on("connection", socket => socket.on("message", data => {
      const frame = JSON.parse(String(data))
      const respond = (response: object) =>
        socket.send(JSON.stringify({ type: "response", request_id: frame.request_id, response, error: null }))
      if (frame.request?.Device) {
        const command = frame.request.Device.command
        if (command.action === "status") {
          respond({ Device: { result: { wifi: { enabled: radioOn, radio_available: true, networks: [] } } } })
          return
        }
        if (failure) {
          respond({ Error: { code: failure, message: value } })
          return
        }
        selected = command.ssid === ssid && command.action === "connect" && !("password" in command)
        matching = "secret-request-wifi-" + command.selection_id + "-cafe"
        const prompts = ["secret-request-wifi-other", matching].map(interaction_id => ({
          interaction_id, kind: "vault_secret", session_id: "kernel-access", title: "Join " + ssid + "?",
        }))
        pending = () => respond({ Error: { code: "wifi_password_wrong", message: value } })
        subscribed?.send(JSON.stringify({ type: "event", event_id: 1, event: { event: "passkey_prompts_changed", prompts } }))
      } else if (frame.request?.RespondToInteraction) {
        const answer = frame.request.RespondToInteraction
        answered = answer.interaction_id === matching && answer.choice_id === "secret" && answer.custom_reply === value
        respond({ InteractionResponded: {} })
        pending?.()
      } else {
        subscribed = socket
        respond({ ok: true })
      }
    }))
    const proc = spawn(process.execPath, [fileURLToPath(new URL(import.meta.url.endsWith(".ts") ? "index.ts" : "index.js", import.meta.url)), "--kiosk-wifi"], {
      env: { HOME: root, CHARIOX_HOME: root, CHARIOX_ACTIVE_KERNEL_REGISTRY_DIR: root },
      timeout: 5000,
    })
    let diagnostics = ""
    proc.stderr.on("data", chunk => { diagnostics += chunk })
    const exit = new Promise(resolve => proc.once("close", resolve))
    const states = []
    proc.stdin.write(JSON.stringify({ action: "connect", ssid }) + "\n")
    for await (const line of createInterface({ input: proc.stdout })) {
      assert.ok(!line.includes(value))
      const reply = JSON.parse(line)
      states.push(reply.state)
      if (reply.state === "password") proc.stdin.write(JSON.stringify(value) + "\n")
    }
    assert.equal(await exit, 0)
    assert.ok(!diagnostics.includes(value))
    assert.deepEqual(states, ["password", "correct"])
    assert.ok(answered && selected)
    for (const [code, enabled, state] of [
      ["wifi_off", false, "off"], ["wifi_network_not_in_range", true, "missing"],
      ["wifi_network_not_in_range", false, "off"], ["wifi_join_timeout", true, "timeout"],
      ["device_locked", true, "locked"],
    ] as const) {
      failure = code
      radioOn = enabled
      const child = spawn(proc.spawnfile, proc.spawnargs.slice(1), {
        env: { HOME: root, CHARIOX_HOME: root, CHARIOX_ACTIVE_KERNEL_REGISTRY_DIR: root },
        timeout: 5000,
      })
      let output = ""
      child.stdout.on("data", chunk => { output += chunk })
      child.stderr.on("data", chunk => { diagnostics += chunk })
      const done = new Promise(resolve => child.once("close", resolve))
      child.stdin.end(JSON.stringify({ action: "connect", ssid }) + "\n")
      assert.equal(await done, 0)
      assert.ok(!output.includes(value) && !diagnostics.includes(value))
      assert.deepEqual(JSON.parse(output), { state })
    }
  } finally {
    for (const socket of server.clients) socket.terminate()
    server.close()
    await rm(root, { recursive: true, force: true })
  }
})

test("the local Wi-Fi panel learns which networks will ask for a password, without any of the passwords' entries", async () => {
  const root = await mkdtemp(join(tmpdir(), "kiosk-wifi-"))
  const server = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  const network = (ssid: string, security: string, saved = false) =>
    ({ ssid, security, saved, connected: false, strength: 50 })
  const entry = (id: string, target: object) =>
    ({ id, source: { type: "vault" }, metadata: { created_by_kind: "agent", use_binding: { value_kind: "secret", target } } })
  let unlocked = true
  try {
    await new Promise<void>(resolve => server.once("listening", resolve))
    const address = server.address()
    assert.ok(address && typeof address === "object")
    await writeFile(join(root, "kernel-test.json"), JSON.stringify({
      schema_version: 1, kernel_id: "kernel-test", machine_id: "phone", host: "127.0.0.1",
      port: address.port, heartbeat_at_ms: Date.now(),
    }))
    server.on("connection", socket => socket.on("message", data => {
      const frame = JSON.parse(String(data))
      const answers: Record<string, object> = {
        Device: { Device: { result: { wifi: { enabled: true, radio_available: true, networks: [
          network("New", "password"), network("Stored", "password"), network("Joined", "password", true),
          network("Open", "open"), network("Work", "enterprise"),
        ] } } } },
        GetCredentialVaultStatus: { CredentialVaultStatus: { status: { unlocked } } },
        ListCredentials: { CredentialsListed: { credentials: [
          entry("private-entry", { kind: "wifi", ssid: "Stored" }), entry("other-entry", { kind: "site" }),
        ] } },
      }
      const kind = Object.keys(frame.request)[0]!
      socket.send(JSON.stringify({ type: "response", request_id: frame.request_id, response: answers[kind] ?? { ok: true }, error: null }))
    }))
    for (const [open, expected] of [[true, ["New"]], [false, []]] as const) {
      unlocked = open
      const child = spawn(process.execPath, [fileURLToPath(new URL(import.meta.url.endsWith(".ts") ? "index.ts" : "index.js", import.meta.url)), "--kiosk-wifi"], {
        env: { HOME: root, CHARIOX_HOME: root, CHARIOX_ACTIVE_KERNEL_REGISTRY_DIR: root },
        timeout: 5000,
      })
      let output = ""
      child.stdout.on("data", chunk => { output += chunk })
      const done = new Promise(resolve => child.once("close", resolve))
      child.stdin.end(JSON.stringify({ action: "status" }) + "\n")
      assert.equal(await done, 0)
      assert.ok(!output.includes("private-entry"))
      const rows: { ssid: string; asks: boolean }[] = JSON.parse(output).rows
      assert.equal(rows.length, 5)
      assert.deepEqual(rows.filter(row => row.asks).map(row => row.ssid), expected)
    }
  } finally {
    for (const socket of server.clients) socket.terminate()
    server.close()
    await rm(root, { recursive: true, force: true })
  }
})

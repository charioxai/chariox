// One request per private pipe from kiosk-start. Never use a relay, browser,
// command-line secret, generic request forwarder or a diagnostic containing input.
import { createInterface } from "node:readline"
import { LocalIpcClient } from "@chariox/kernel-client/ipc"
import { wifiPanelRows, wifiRecovery, wifiSelection, type WifiNetwork } from "@chariox/kernel-client/wifi-panel"
import {
  createCredentialVaultRequest, getCredentialVaultStatusRequest,
  unlockCredentialVaultRequest, type VaultUnlockDuration,
} from "./ipc-requests.js"
import { loadLocalKernelPresences, localKernelEndpoint } from "./local-kernel-presence.js"

interface Wifi {
  enabled: boolean
  radio_available: boolean
  networks: WifiNetwork[]
}

interface Entry {
  id: string
  description?: string
  source: { type: string }
  metadata?: {
    created_by_kind: string
    use_binding?: { value_kind: string; target: { kind: string; ssid?: string } }
  }
}

type Request =
  | { action: "create"; passphrase: string }
  | { action: "unlock"; passphrase: string; minutes: number }
  | { action: "connect"; ssid: string; correct?: boolean; entry?: string }
  | { action: "status" | "scan" | "enable"; order?: string[] }

interface Result {
  Error?: { code: string }
  Device?: { result: { wifi: Wifi } }
  CredentialsListed?: { credentials: Entry[] }
  CredentialVaultUnlocked?: unknown
  CredentialVaultStatus?: { status: { awaiting_passphrase?: boolean } }
}

function output(value: object) {
  process.stdout.write(JSON.stringify(value) + "\n")
}

async function request(client: LocalIpcClient, body: object) {
  const reply = await client.send<Result>(body)
  if (reply.Error) throw reply.Error
  return reply
}

async function choices(client: LocalIpcClient, ssid: string) {
  const reply = await request(client, { ListCredentials: null })
  return reply.CredentialsListed!.credentials.flatMap(entry => {
    const binding = entry.metadata?.use_binding
    return entry.source.type === "vault" && entry.metadata?.created_by_kind === "owner_password"
      && binding?.value_kind === "secret" && binding.target.kind === "wifi" && binding.target.ssid === ssid
      ? [{ id: entry.id, label: entry.description || "Saved password" }] : []
  })
}

async function run(client: LocalIpcClient, input: Request, read: () => Promise<unknown>) {
  if (input.action === "create") {
    const reply = await request(client, createCredentialVaultRequest(input.passphrase))
    if (!reply.CredentialVaultUnlocked) throw new Error()
    output({ state: "unlocked" })
    return
  }
  if (input.action === "unlock") {
    const duration: VaultUnlockDuration = input.minutes === 0 ? { kind: "once" } : { kind: "minutes", minutes: input.minutes }
    const reply = await request(client, unlockCredentialVaultRequest(input.passphrase, duration, "settings"))
    if (!reply.CredentialVaultUnlocked) throw new Error()
    output({ state: "unlocked" })
    return
  }
  const wifi = async (command: object) => {
    const result = await request(client, { Device: { command: { op: "wifi", ...command } } })
    return result.Device!.result.wifi
  }
  let state: Wifi
  if (input.action === "connect") {
    const selection = wifiSelection(input.ssid)
    let answered = false
    const off = client.onKernelEvent(event => {
      if (answered || event.event !== "passkey_prompts_changed") return
      const prompt = event.prompts.find(p => p.kind === "vault_secret" && p.session_id === "kernel-access"
        && p.interaction_id.startsWith(`secret-request-wifi-${selection.selection_id}-`))
      if (!prompt) return
      answered = true
      output({ state: "password" })
      void read().then(async value => {
        const answer = typeof value === "string" && value ? { choice_id: "secret", custom_reply: value } : { choice_id: "cancel" }
        await request(client, { RespondToInteraction: {
          session_id: prompt.session_id, interaction_id: prompt.interaction_id, ...answer,
        } })
      }).catch(() => { void client.close() })
    })
    try {
      await client.subscribeToRoomList()
      state = await wifi({
        ...selection,
        ...(input.correct ? { request_password: true } : {}),
        ...(input.entry ? { password_ref: input.entry } : {}),
      })
    } catch (error) {
      const code = error instanceof Object && "code" in error && typeof error.code === "string" ? error.code : null
      const action = wifiRecovery(code)
      if (action === "choose") output({ state: action, choices: await choices(client, input.ssid) })
      else if (action === "unlock") {
        const status = (await request(client, getCredentialVaultStatusRequest())).CredentialVaultStatus!.status
        output({ state: status.awaiting_passphrase ? "setup" : "unlock" })
      } else if (action === "correct") output({ state: action })
      else output({ state: code === "wifi_password_required" ? "cancelled" : "check" })
      return
    } finally {
      off()
    }
    output({ state: state.networks.some(n => n.ssid === input.ssid && n.connected) ? "joined" : "check" })
    return
  }
  state = await wifi(input.action === "enable" ? { action: "set_enabled", enabled: true }
    : { action: input.action === "scan" ? "scan" : "status" })
  output({
    state: "networks", enabled: state.enabled, available: state.radio_available,
    rows: wifiPanelRows(input.order ?? [], state.networks, null),
  })
}

export async function kioskWifi() {
  const lines = createInterface({ input: process.stdin, crlfDelay: Infinity })
  const stream = lines[Symbol.asyncIterator]()
  const read = async () => {
    const line = await stream.next()
    return line.done ? null : JSON.parse(line.value)
  }
  let client: LocalIpcClient | undefined
  try {
    const input = await read()
    const active = loadLocalKernelPresences()
    const local = active.length === 1 ? active[0] : null
    if (!local || !["127.0.0.1", "::1"].includes(local.host)) throw new Error()
    client = new LocalIpcClient(localKernelEndpoint(local), { controlRequestRetryDeadlineMs: 0 })
    await run(client, input, read)
  } catch {
    output({ state: "unavailable" })
  } finally {
    lines.close()
    await client?.close()
  }
}

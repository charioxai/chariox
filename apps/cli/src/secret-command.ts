import type { VaultSecretRequestedResponse, VaultSecretStatus, VaultSecretStatusResponse } from "@chariox/kernel-client/kernel-types"
import { CommandFailure, parseArguments, usageOf } from "./agent-command-table.js"
import { reportFailure, withKernel } from "./kernels-command.js"

const POLL_MS = 2000
const REQUEST_SECONDS = 30
const WAIT_SECONDS = 660
const SETTLED_EXIT: Record<Exclude<VaultSecretStatus, "pending">, number> = { stored: 0, cancelled: 3, timed_out: 5 }

type Send = (body: Record<string, unknown>) => Promise<unknown>

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function expectOwnRecord(response: unknown, key: string): Record<string, unknown> {
  if (!isPlainRecord(response) || !Object.hasOwn(response, key) || !isPlainRecord(response[key])) {
    throw new Error(`Unexpected kernel response: expected ${key}`)
  }
  return response[key] as Record<string, unknown>
}

function settledExitCode(state: unknown): number {
  if (typeof state === "string" && Object.hasOwn(SETTLED_EXIT, state)) {
    return SETTLED_EXIT[state as keyof typeof SETTLED_EXIT]
  }
  return 1
}

function seconds(value: string | true | undefined): number {
  if (value === undefined) return WAIT_SECONDS
  const parsed = Number(value)
  if (!Number.isFinite(parsed) || parsed <= 0) throw new CommandFailure("usage", "--timeout needs a positive number of seconds")
  return parsed
}

async function status(send: Send, interactionId: string): Promise<VaultSecretStatusResponse["VaultSecretStatusReported"]> {
  return expectOwnRecord(
    await send({ GetVaultSecretStatus: { interaction_id: interactionId } }),
    "VaultSecretStatusReported",
  ) as unknown as VaultSecretStatusResponse["VaultSecretStatusReported"]
}

async function request(argv: string[]): Promise<number> {
  const { flags, repeated, positionals } = parseArguments("secret request", argv)
  const credentialId = positionals[0]?.trim()
  if (!credentialId) throw new CommandFailure("usage", usageOf("secret request"))
  const label = flags.get("--label")
  if (typeof label !== "string" || !label.trim()) throw new CommandFailure("usage", usageOf("secret request"))
  const hosts = repeated.get("--host") ?? []
  if (hosts.some(host => !host.trim())) throw new CommandFailure("usage", usageOf("secret request"))
  const socket = flags.get("--socket") as string | undefined
  const waitSeconds = seconds(flags.get("--timeout"))
  return withKernel({ socket, timeoutSeconds: REQUEST_SECONDS }, async send => {
    const asked = await send({ RequestVaultSecret: { credential_id: positionals[0], label, hosts, overwrite: flags.has("--overwrite") } })
    const requested = expectOwnRecord(asked, "VaultSecretRequested") as unknown as VaultSecretRequestedResponse["VaultSecretRequested"]
    console.log(requested.link)
    console.log(JSON.stringify(requested))
    if (flags.has("--no-wait")) return 6
    const deadline = Date.now() + waitSeconds * 1000
    for (;;) {
      const current = await status(send, requested.interaction_id)
      if (current.status !== "pending") {
        console.log(JSON.stringify({ interaction_id: current.interaction_id, credential_id: current.credential_id, status: current.status }))
        return settledExitCode(current.status)
      }
      if (Date.now() >= deadline) throw new CommandFailure("kernel_request_timeout", `the user has not answered yet; run chariox secret status ${requested.interaction_id}`)
      await new Promise(resolve => setTimeout(resolve, POLL_MS))
    }
  })
}

async function list(argv: string[]): Promise<number> {
  const { flags } = parseArguments("secret list", argv)
  const listed = await withKernel(
    {
      socket: flags.get("--socket") as string | undefined,
      kernel: flags.get("--kernel") as string | undefined,
      timeoutSeconds: REQUEST_SECONDS,
    },
    async send => expectOwnRecord(await send({ ListCredentials: null }), "CredentialsListed"),
  )
  console.log(JSON.stringify(listed))
  return 0
}

async function statusOf(argv: string[]): Promise<number> {
  const { flags, positionals } = parseArguments("secret status", argv)
  if (!positionals[0]?.trim()) throw new CommandFailure("usage", usageOf("secret status"))
  const current = await withKernel({ socket: flags.get("--socket") as string | undefined, timeoutSeconds: REQUEST_SECONDS }, send => status(send, positionals[0]!))
  console.log(JSON.stringify(current))
  return current.status === "pending" ? 6 : settledExitCode(current.status)
}

export async function runSecretCommand(argv: string[]): Promise<boolean> {
  if (argv[0] !== "secret") return false
  const usage = `${usageOf("secret list")} | ${usageOf("secret request")} | ${usageOf("secret status")}`
  try {
    if (argv[1] === "--help") console.log(usage)
    else if (argv[1] === "list") process.exitCode = await list(argv.slice(2))
    else if (argv[1] === "request") process.exitCode = await request(argv.slice(2))
    else if (argv[1] === "status") process.exitCode = await statusOf(argv.slice(2))
    else throw new CommandFailure("usage", usage)
  } catch (error) { reportFailure(error) }
  return true
}

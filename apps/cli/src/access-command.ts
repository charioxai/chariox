import { kernelUnixClient } from "./kernel-unix-client.js"
import { LocalIpcClient } from "@chariox/kernel-client/ipc"
import type { KernelAccessCoveredResponse, KernelAccessGrantedResponse, KernelAccessGrantsListedResponse, KernelAccessJobCoveredResponse, KernelAccessRevokedResponse, KernelAccessStatus, KernelAccessStatusResponse } from "@chariox/kernel-client/kernel-types"
import { CommandFailure, parseFlags, usageOf } from "./agent-command-table.js"
import { reportFailure } from "./kernels-command.js"
import { FOLLOWS_NOTHING_NOTE } from "./events-command.js"

const MAX_U32 = 0xffff_ffff

function parseDecimalU32(raw: string): number {
  const trimmed = raw.trim()
  if (!/^\d+$/.test(trimmed)) return Number.NaN
  const value = Number(trimmed)
  return Number.isSafeInteger(value) && value <= MAX_U32 ? value : Number.NaN
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function expectOwnRecord(response: unknown, key: string): Record<string, unknown> {
  if (!isPlainRecord(response) || !Object.hasOwn(response, key) || !isPlainRecord(response[key])) {
    throw new Error(`Unexpected kernel response: expected ${key}`)
  }
  return response[key] as Record<string, unknown>
}

// The kernel picks the holder from this process's host ancestry unless --holder-pid names one:
// inside a provider sandbox, pids this process can see are not host pids.
function holderPid(flags: Map<string, string | true>): { holder_pid?: number } {
  if (!flags.has("--holder-pid")) return {}
  const holder = parseDecimalU32(String(flags.get("--holder-pid") ?? ""))
  if (holder === 1) throw new CommandFailure("usage", "PID 1 cannot hold kernel access. Pass the caller process PID (greater than 1).")
  if (!Number.isSafeInteger(holder) || holder < 1) throw new CommandFailure("usage", "Holder PID must be a whole number greater than 1. Pass the caller process PID.")
  return { holder_pid: holder }
}

export function parseAccessRequest(argv: string[]) {
  const flags = parseFlags("access request", argv)
  const termCount = Number(flags.has("--until-exit")) + Number(flags.has("--minutes")) + Number(flags.has("--durable"))
  if (termCount > 1) throw new CommandFailure("usage", "Choose one of --until-exit, --durable, or --minutes")
  const minutes = flags.has("--minutes") ? parseDecimalU32(String(flags.get("--minutes") ?? "")) : undefined
  if (minutes !== undefined && (!Number.isSafeInteger(minutes) || minutes < 1)) throw new CommandFailure("usage", "Access requires a positive integer lifetime")
  const durable = flags.has("--durable")
  const term = flags.has("--until-exit") || durable ? "until_holder_exits" as const : minutes !== undefined ? { minutes } : undefined
  const noWait = flags.has("--no-wait")
  const reason = flags.get("--reason") as string | undefined
  return {
    request: { RequestKernelAccess: { ...holderPid(flags), ...(term ? { term } : {}), ...(noWait ? { no_wait: true } : {}), ...(durable ? { durable: true } : {}), ...(reason !== undefined ? { reason } : {}) } },
    socket: flags.get("--socket") as string | undefined,
    noWait,
  }
}

// A grant says what it follows: a new one follows nothing, and the answer names the commands that change that.
function followsFields(follows: number | undefined): { follows?: number; note?: string } {
  return follows === undefined ? {} : { follows, ...(follows === 0 ? { note: FOLLOWS_NOTHING_NOTE } : {}) }
}
function printStatus(status: KernelAccessStatus): void {
  const { state, holder_pid, reason, follows, kernels } = status
  console.log(JSON.stringify({
    status: state,
    holder_pid,
    ...followsFields(follows),
    ...(reason ? { reason: reason.code, message: reason.message } : {}),
    ...(kernels?.length ? { kernels } : {}),
  }))
}

async function requestAccess(argv: string[]): Promise<void> {
  const { request, socket, noWait } = parseAccessRequest(argv)
  const client = kernelUnixClient(socket)
  try {
    if (noWait) {
      const payload = expectOwnRecord(await client.send<KernelAccessStatusResponse>(request), "KernelAccessStatus")
      const status = expectOwnRecord(payload, "status") as unknown as KernelAccessStatus
      if (status.state === "granted" && status.grant) {
        console.log(JSON.stringify({
          ...status.grant,
          ...followsFields(status.follows),
          ...(status.kernels?.length ? { kernels: status.kernels } : {}),
        }))
        return
      }
      if (status.state !== "pending") {
        throw new CommandFailure(
          status.reason?.code ?? "kernel_access_ended",
          status.reason?.message ?? "The access request ended before the owner could approve it.",
        )
      }
      // The kernel waits for the owner and binds the answer to the holder: this process may exit.
      console.log(JSON.stringify({
        status: status.state,
        holder_pid: status.holder_pid,
        message: status.reason?.message ?? "Waiting for the owner.",
        note: "Run chariox access status to check the decision.",
      }))
      process.exitCode = 6
      return
    }
    console.error("Waiting for the owner to approve kernel access.")
    const granted = expectOwnRecord(await client.send<KernelAccessGrantedResponse>(request), "KernelAccessGranted")
    const grant = expectOwnRecord(granted, "grant")
    // A grant just issued has made no subscription yet.
    console.log(JSON.stringify({ ...grant, ...followsFields(0) }))
  } finally { await client.close() }
}

async function coverProcess(argv: string[]): Promise<void> {
  const flags = parseFlags("access cover", argv)
  const hasPid = flags.has("--pid")
  const hasJob = flags.has("--job")
  if (hasPid && hasJob) {
    throw new CommandFailure("usage", "Choose --pid or --job, not both.")
  }
  if (!hasPid && !hasJob) {
    throw new CommandFailure("usage", "Pass --pid PID (for a background process) or --job NAME (for a scheduled job).")
  }
  if (hasJob) {
    const name = String(flags.get("--job") ?? "").trim()
    if (!name) {
      throw new CommandFailure("usage", "Cover --job requires a non-empty scheduled job name.")
    }
    const client = kernelUnixClient(flags.get("--socket") as string | undefined)
    try {
      const covered = expectOwnRecord(await client.send<KernelAccessJobCoveredResponse>({ CoverKernelAccessJob: { name } }), "KernelAccessJobCovered")
      console.log(JSON.stringify(covered))
    } finally { await client.close() }
    return
  }
  const pid = parseDecimalU32(String(flags.get("--pid") ?? ""))
  if (pid === 1) throw new CommandFailure("usage", "PID 1 cannot be covered by a kernel access grant. Pass the process PID to cover (greater than 1).")
  if (!Number.isSafeInteger(pid) || pid < 1) throw new CommandFailure("usage", "Cover --pid must be a whole number greater than 1. Pass the process PID to cover.")
  const client = kernelUnixClient(flags.get("--socket") as string | undefined)
  try {
    const covered = expectOwnRecord(await client.send<KernelAccessCoveredResponse>({ CoverKernelAccessProcess: { pid } }), "KernelAccessCovered")
    console.log(JSON.stringify(covered))
  } finally { await client.close() }
}

async function reattachAccess(argv: string[]): Promise<void> {
  const flags = parseFlags("access reattach", argv)
  const client = kernelUnixClient(flags.get("--socket") as string | undefined)
  try {
    const payload = expectOwnRecord(await client.send<KernelAccessStatusResponse>({
      RequestKernelAccess: { ...holderPid(flags), term: "until_holder_exits", no_wait: true, durable: true, reattach_only: true },
    }), "KernelAccessStatus")
    const status = expectOwnRecord(payload, "status") as unknown as KernelAccessStatus
    if (status.state === "granted" && status.grant) {
      console.log(JSON.stringify({ ...status.grant, ...followsFields(status.follows) }))
      return
    }
    throw new CommandFailure(
      status.reason?.code ?? "kernel_access_not_covered",
      status.reason?.message ?? "This process has no approved durable access identity.",
    )
  } finally { await client.close() }
}

async function accessStatus(argv: string[]): Promise<void> {
  const flags = parseFlags("access status", argv)
  const payload = holderPid(flags)
  const client = kernelUnixClient(flags.get("--socket") as string | undefined)
  try {
    const response = expectOwnRecord(await client.send<KernelAccessStatusResponse>({ GetKernelAccessStatus: payload }), "KernelAccessStatus")
    printStatus(expectOwnRecord(response, "status") as unknown as KernelAccessStatus)
  } finally { await client.close() }
}

const ACCESS_USAGE = [usageOf("access request"), usageOf("access reattach"), usageOf("access status"), usageOf("access cover"), "chariox access list", "chariox access revoke <id|--all>"].join(" | ")

export async function runAccessCommand(argv: string[]): Promise<boolean> {
  if (argv[0] !== "access") return false
  if (argv[1] === "--help") {
    console.log(ACCESS_USAGE)
    return true
  }
  const direct = new Map([
    ["request", requestAccess], ["reattach", reattachAccess], ["status", accessStatus], ["cover", coverProcess],
  ]).get(argv[1] ?? "")
  try {
    if (direct) await direct(argv.slice(2))
    else await listOrRevoke(argv)
  } catch (error) { reportFailure(error) }
  return true
}

function accessOwnerEndpoint(): string {
  const configured = process.env.CHARIOX_KERNEL_URL?.trim()
  if (configured) return configured
  const rawHost = process.env.CHARIOX_KERNEL_HOST?.trim() || "127.0.0.1"
  const host = rawHost.includes(":") && !rawHost.startsWith("[") ? `[${rawHost}]` : rawHost
  const rawPort = process.env.CHARIOX_KERNEL_PORT?.trim() || "43118"
  const port = parseDecimalU32(rawPort)
  if (!Number.isSafeInteger(port) || port < 1 || port > 65535) {
    throw new CommandFailure("usage", "CHARIOX_KERNEL_PORT must be an integer between 1 and 65535.")
  }
  return `ws://${host}:${port}`
}

async function listOrRevoke(argv: string[]): Promise<void> {
  if (!(argv[1] === "list" && argv.length === 2) && !(argv[1] === "revoke" && argv.length === 3)) throw new CommandFailure("usage", ACCESS_USAGE)
  const grantArg = argv[1] === "revoke" ? argv[2]!.trim() : ""
  if (argv[1] === "revoke" && !grantArg) throw new CommandFailure("usage", ACCESS_USAGE)
  const endpoint = accessOwnerEndpoint()
  const client = new LocalIpcClient(endpoint)
  try {
    if (argv[1] === "list") {
      const listed = expectOwnRecord(await client.send<KernelAccessGrantsListedResponse>({ ListKernelAccessGrants: {} }), "KernelAccessGrantsListed")
      console.log(JSON.stringify(listed, null, 2))
    } else {
      const revoked = expectOwnRecord(await client.send<KernelAccessRevokedResponse>({ RevokeKernelAccessGrant: { grant_id: grantArg === "--all" ? null : grantArg } }), "KernelAccessRevoked")
      console.log(`Revoked ${revoked.revoked} grants`)
    }
  } finally { await client.close() }
}

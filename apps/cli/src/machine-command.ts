import { createHash } from "node:crypto"
import type { OwnerInteraction, OwnerInteractionsListedResponse } from "@chariox/kernel-client/kernel-types"
import { CommandFailure, parseArguments, usageOf } from "./agent-command-table.js"
import { reportFailure, withKernel } from "./kernels-command.js"

// An acquire may wait for the owner's decision (the kernel waits up to 300 s) before the service answers.
const ACQUIRE_SECONDS = 330
const REQUEST_SECONDS = 60
const CARD_POLL_MS = 1500
const MACHINE_CARD_PREFIX = "machine-acquisition-"
const ANONYMOUS_REQUEST_ID = /^machine-(a[0-9a-f]{16})-[0-9a-f]{32}$/
const USAGE = ["machine options", "machine acquire", "machine status", "machine release", "machine limits"].map(usageOf).join(" | ")

type Send = (body: Record<string, unknown>) => Promise<unknown>
type Flags = Map<string, string | true>

function shortHash(input: string): string {
  return createHash("sha256").update(input).digest("hex").slice(0, 16)
}

export function machineAcquisitionCardPrefix(request: { requestId?: string | undefined; classId?: string | undefined; region?: string | undefined }): string {
  if (request.requestId !== undefined) {
    const anonymous = ANONYMOUS_REQUEST_ID.exec(request.requestId)
    if (anonymous) return `${MACHINE_CARD_PREFIX}${anonymous[1]}-`
    return `${MACHINE_CARD_PREFIX}r${shortHash(`request\0${request.requestId}`)}-`
  }
  return `${MACHINE_CARD_PREFIX}a${shortHash(`anonymous\0${request.classId ?? ""}\0${request.region ?? ""}`)}-`
}

function timeoutOf(flags: Flags, fallback: number): number {
  const value = flags.get("--timeout")
  if (value === undefined) return fallback
  const seconds = Number(value)
  if (!Number.isFinite(seconds) || seconds <= 0) throw new CommandFailure("usage", "--timeout needs a positive number of seconds")
  return seconds
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

async function acquisition(flags: Flags, fallbackSeconds: number, request: Record<string, unknown>, use: (send: Send) => Promise<unknown> = send => send({ MachineAcquisition: request })): Promise<void> {
  const response = await withKernel({ socket: flags.get("--socket") as string | undefined, kernel: flags.get("--kernel") as string | undefined, timeoutSeconds: timeoutOf(flags, fallbackSeconds) }, use)
  const payload = isPlainRecord(response) && Object.hasOwn(response, "MachineAcquisition")
    ? response.MachineAcquisition
    : undefined
  if (!isPlainRecord(payload) || !Object.hasOwn(payload, "result")) {
    throw new Error("Unexpected kernel response: expected MachineAcquisition.result")
  }
  console.log(JSON.stringify(payload.result, null, 2))
}


async function pendingCard(send: Send, prefix: string): Promise<OwnerInteraction | undefined> {
  const response = await send({ ListOwnerInteractions: {} })
  const listed = isPlainRecord(response) && Object.hasOwn(response, "OwnerInteractionsListed")
    ? response.OwnerInteractionsListed
    : undefined
  const interactions = isPlainRecord(listed) && Object.hasOwn(listed, "interactions") && Array.isArray(listed.interactions)
    ? listed.interactions as OwnerInteraction[]
    : []
  return interactions.find(card => card && typeof card.interaction_id === "string" && card.interaction_id.startsWith(prefix))
}

// An agent acting for the owner gets the owner's card; say so once while the kernel waits for the answer.
async function reportPendingCard(send: Send, answered: Promise<unknown>, prefix: string): Promise<void> {
  let settled = false
  let wake: (() => void) | undefined
  void answered.then(() => { settled = true; wake?.() }, () => { settled = true; wake?.() })
  while (!settled) {
    await new Promise<void>(resolve => {
      const timer = setTimeout(() => { wake = undefined; resolve() }, CARD_POLL_MS)
      wake = () => { clearTimeout(timer); wake = undefined; resolve() }
    })
    if (settled) return
    const card = await pendingCard(send, prefix).catch(() => undefined)
    if (card) {
      console.error(`Waiting for the owner to approve this machine (card ${card.interaction_id}).`)
      return
    }
  }
}

// Each filter narrows the list, so a long catalog can be searched for the machine the work needs.
async function options(argv: string[]): Promise<void> {
  const { flags } = parseArguments("machine options", argv)
  const text = (flag: string) => { const value = flags.get(flag); return typeof value === "string" ? value : undefined }
  const whole = (flag: string) => {
    const value = text(flag)
    if (value === undefined) return undefined
    if (!/^\d{1,9}$/.test(value) || Number(value) < 1) throw new CommandFailure("usage", `${flag} needs a whole number, 1 or more`)
    return Number(value)
  }
  const rate = text("--max-rate")
  const filters = { query: text("--query"), region: text("--region"), architecture: text("--arch"), min_vcpu: whole("--min-vcpu"), min_ram_gb: whole("--min-ram-gb"), max_rate_per_minute_micros: rate === undefined ? undefined : microsOf(rate, "--max-rate") }
  await acquisition(flags, REQUEST_SECONDS, { action: "options", ...Object.fromEntries(Object.entries(filters).filter(([, value]) => value !== undefined)) })
}

async function acquire(argv: string[]): Promise<void> {
  const { flags, positionals: [classId] } = parseArguments("machine acquire", argv)
  if (!classId?.trim()) throw new CommandFailure("usage", usageOf("machine acquire"))
  const region = flags.get("--region")
  const requestId = flags.get("--request-id")
  const regionText = typeof region === "string" ? region : undefined
  const requestIdText = typeof requestId === "string" ? requestId : undefined
  const logins = flags.get("--logins")
  const request = { action: "acquire", class_id: classId, ...(regionText !== undefined ? { region: regionText } : {}), ...(requestIdText !== undefined ? { request_id: requestIdText } : {}), ...(typeof logins === "string" ? { logins: loginsOf(logins) } : {}) }
  const cardPrefix = machineAcquisitionCardPrefix({ requestId: requestIdText, classId, region: regionText })
  await acquisition(flags, ACQUIRE_SECONDS, request, async send => {
    const answered = send({ MachineAcquisition: request })
    const [result] = await Promise.all([answered, reportPendingCard(send, answered, cardPrefix)])
    return result
  })
}

async function status(argv: string[]): Promise<void> {
  const { flags, positionals: [allocationRef] } = parseArguments("machine status", argv)
  if (allocationRef !== undefined && !allocationRef.trim()) throw new CommandFailure("usage", usageOf("machine status"))
  const requestId = flags.get("--request-id")
  const requestIdText = typeof requestId === "string" ? requestId : undefined
  if (allocationRef !== undefined && requestIdText !== undefined) {
    throw new CommandFailure("usage", "Pass ALLOCATION_REF or --request-id, not both")
  }
  await acquisition(flags, REQUEST_SECONDS, {
    action: "status",
    ...(allocationRef === undefined ? {} : { allocation_ref: allocationRef }),
    ...(requestIdText === undefined ? {} : { request_id: requestIdText }),
  })
}

async function release(argv: string[]): Promise<void> {
  const { flags, positionals: [allocationRef] } = parseArguments("machine release", argv)
  if (!allocationRef?.trim()) throw new CommandFailure("usage", usageOf("machine release"))
  await acquisition(flags, REQUEST_SECONDS, { action: "release", allocation_ref: allocationRef })
}


// PROVIDER/ACCOUNT, separated by commas: each login the machine gets is named, none is copied otherwise.
function loginsOf(text: string): { provider: string; account_profile: string }[] {
  return text.split(",").map(entry => {
    const [provider = "", account_profile = "", ...rest] = entry.trim().split("/")
    if (!provider || !account_profile || rest.length > 0) throw new CommandFailure("usage", "--logins needs PROVIDER/ACCOUNT, such as codex/default, separated by commas")
    return { provider, account_profile }
  })
}

// A decimal amount in the account's currency, as millionths.
function microsOf(text: string, flag = "--spend"): number {
  if (!/^\d{1,9}(\.\d{1,6})?$/.test(text)) throw new CommandFailure("usage", `${flag} needs an amount such as 15 or 7.50`)
  const [whole, fraction = ""] = text.split(".")
  return Number(whole) * 1_000_000 + Number(fraction.padEnd(6, "0"))
}

function countOf(text: string): number {
  if (!/^\d{1,9}$/.test(text) || Number(text) < 1) throw new CommandFailure("usage", "--machines needs a whole number of machines, 1 or more")
  return Number(text)
}

// Without --machines or --spend this reads the limits; with them it changes the account's, or with --scope no-ask the person's daily budget (--spend only).
async function limits(argv: string[]): Promise<void> {
  const { flags } = parseArguments("machine limits", argv)
  const scope = flags.get("--scope") ?? "account"
  if (scope !== "account" && scope !== "no-ask") throw new CommandFailure("usage", "--scope is account or no-ask")
  const machines = flags.get("--machines")
  const spend = flags.get("--spend")
  if (typeof machines !== "string" && typeof spend !== "string") {
    if (flags.has("--scope")) throw new CommandFailure("usage", "--scope names which limits --machines or --spend change")
    await acquisition(flags, REQUEST_SECONDS, { action: "limits" })
    return
  }
  const request = {
    action: "set_limits", scope: scope === "no-ask" ? "no_ask" : "account",
    ...(typeof machines === "string" ? { machines_at_once: countOf(machines) } : {}),
    ...(typeof spend === "string" ? { spend_per_day_micros: microsOf(spend) } : {}),
  }
  if (typeof machines === "string" && scope === "no-ask") throw new CommandFailure("usage", "Acquiring without asking has no machine count: its one limit is the daily budget, --spend")
  await acquisition(flags, ACQUIRE_SECONDS, request)
}

export async function runMachineCommand(argv: string[]): Promise<boolean> {
  if (argv[0] !== "machine") return false
  try {
    if (argv[1] === "--help") console.log(USAGE)
    else if (argv[1] === "options") await options(argv.slice(2))
    else if (argv[1] === "acquire") await acquire(argv.slice(2))
    else if (argv[1] === "status") await status(argv.slice(2))
    else if (argv[1] === "release") await release(argv.slice(2))
    else if (argv[1] === "limits") await limits(argv.slice(2))
    else throw new CommandFailure("usage", USAGE)
  } catch (error) { reportFailure(error) }
  return true
}

import type { SendRequest } from "./kernel-files.js"
import { CommandFailure } from "./agent-command-table.js"
import { reportFailure, withAgentKernel } from "./kernels-command.js"

export const CALL_USAGE = [
  "Usage: chariox call ACTION [CALL_ID|NUMBER] [--kernel NAME] [--socket PATH]",
  "  status                          the phone modem and the open calls",
  "  answer|decline|hangup CALL_ID   act on a call (a ringing call is also a card in every client and the Inbox)",
  "  route CALL_ID [--muted] [--speaker]   the microphone mute and loudspeaker, as the full new state",
  "  takeover CALL_ID                take the call from the agent (on the phone itself)",
  "  instruct CALL_ID TEXT           tell the agent on the call what to do",
  "  read CALL_ID                    one call, open or ended, with what was said",
  "  history [--limit N] [--before MS]     calls, newest first (default 20)",
  "  place NUMBER                    dial a number for you",
  "  agent PROVIDER MODEL [ACCOUNT]   the phone's call agent: the phone sets it up in its Phone Room (agent none: no call agent)",
].join("\n")

const NEEDS_CALL = new Set(["answer", "decline", "hangup", "route", "read", "takeover", "instruct"])
const VALUE_FLAGS = new Set(["--limit", "--before", "--kernel", "--socket"])
const SWITCHES = new Set(["--muted", "--speaker"])
const DEFAULT_HISTORY = 20

export type CallArguments = { action: string; target: string | undefined; text: string | undefined; account?: string | undefined; flags: Map<string, string | true> }

export function parseCallArguments(argv: readonly string[]): CallArguments {
  const flags = new Map<string, string | true>()
  const positionals: string[] = []
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]!
    if (!arg.startsWith("--")) { positionals.push(arg); continue }
    const value = VALUE_FLAGS.has(arg) ? argv[++i] : SWITCHES.has(arg) ? true : undefined
    if (value === undefined || flags.has(arg)) throw new CommandFailure("usage", CALL_USAGE)
    flags.set(arg, value)
  }
  const most = positionals[0] === "agent" ? 4 : positionals[0] === "instruct" ? 3 : 2
  if (positionals.length < 1 || positionals.length > most) throw new CommandFailure("usage", CALL_USAGE)
  return { action: positionals[0]!, target: positionals[1], text: positionals[2], account: positionals[3], flags }
}

function positiveInteger(value: string | true | undefined, name: string): number | undefined {
  if (value === undefined) return undefined
  const number = Number(value)
  if (!Number.isSafeInteger(number) || number < 1) throw new CommandFailure("usage", `${name} is a positive whole number`)
  return number
}

/** The kernel's `Call` command for `chariox call ACTION [CALL_ID|NUMBER]`. */
export function callCommandOf({ action, target, text, flags }: CallArguments): Record<string, unknown> {
  if (NEEDS_CALL.has(action) && !target) throw new CommandFailure("usage", `call ${action} needs the CALL_ID from call status`)
  if (!NEEDS_CALL.has(action) && action !== "place" && target) throw new CommandFailure("usage", CALL_USAGE)
  if ((flags.has("--muted") || flags.has("--speaker")) && action !== "route") throw new CommandFailure("usage", "--muted and --speaker belong to call route")
  if ((flags.has("--limit") || flags.has("--before")) && action !== "history") throw new CommandFailure("usage", "--limit and --before belong to call history")
  switch (action) {
    case "status": return { op: "status" }
    case "answer": return { op: "answer", call_id: target, handler: { kind: "person" } }
    case "decline": return { op: "decline", call_id: target }
    case "hangup": return { op: "hangup", call_id: target }
    case "route": return { op: "set_audio_route", call_id: target, muted: flags.has("--muted"), speaker: flags.has("--speaker") }
    case "read": return { op: "read", call_id: target, after_seq: 0 }
    case "takeover": return { op: "take_over", call_id: target }
    case "instruct":
      if (!text?.trim()) throw new CommandFailure("usage", "call instruct needs the TEXT the agent should follow")
      return { op: "instruct", call_id: target, text }
    case "history": {
      const before = positiveInteger(flags.get("--before"), "--before")
      return { op: "history", limit: positiveInteger(flags.get("--limit"), "--limit") ?? DEFAULT_HISTORY, ...before === undefined ? {} : { before_ms: before } }
    }
    case "place":
      if (!target) throw new CommandFailure("usage", "call place needs the NUMBER to dial")
      return { op: "place", number: target, handler: { kind: "person" } }
    default: throw new CommandFailure("usage", CALL_USAGE)
  }
}

type CallStatusResult = { event: "status"; status: { policy: Record<string, unknown> } }

/** `call agent PROVIDER MODEL [ACCOUNT]` (or `agent none`): the call policy as it is, with the phone's call agent changed. */
async function setPhoneAgent({ target, text, account }: CallArguments, send: SendRequest): Promise<unknown> {
  if (!target || (target === "none" ? text : !text)) throw new CommandFailure("usage", "call agent needs PROVIDER MODEL [ACCOUNT], or none")
  const current = await send({ Call: { command: { op: "status" } } }) as { Call: { result: CallStatusResult } }
  const policy = { ...current.Call.result.status.policy }
  if (target === "none") delete policy.call_agent
  else policy.call_agent = { provider: target, model: text, account_id: account ?? null }
  const reply = await send({ Call: { command: { op: "set_policy", policy } } }) as { Call: { result: unknown } }
  return reply.Call.result
}

export async function runCall(parsed: CallArguments, send: SendRequest): Promise<unknown> {
  if (parsed.action === "agent") return setPhoneAgent(parsed, send)
  const reply = await send({ Call: { command: callCommandOf(parsed) } }) as { Call: { result: unknown } }
  return reply.Call.result
}

/** `chariox call ...`: the person's phone calls on a kernel with a phone modem. */
export async function runCallCommand(argv: readonly string[]): Promise<boolean> {
  if (argv[0] !== "call") return false
  let kernel: string | undefined
  try {
    if (argv.length === 1 || ["--help", "-h", "help"].includes(argv[1]!)) { console.log(CALL_USAGE); return true }
    const parsed = parseCallArguments(argv.slice(1))
    kernel = parsed.flags.get("--kernel") as string | undefined
    const socket = parsed.flags.get("--socket") as string | undefined
    const result = await withAgentKernel({ socket, kernel }, send => runCall(parsed, send))
    console.log(JSON.stringify(result))
  } catch (error) { reportFailure(error, kernel ?? null) }
  return true
}

import type { SendRequest } from "./kernel-files.js"
import { CommandFailure, parseArguments, usageOf, wantsHelp } from "./agent-command-table.js"
import { reportFailure, withAgentKernel } from "./kernels-command.js"

type Parsed = ReturnType<typeof parseArguments>

const NEEDS_CALL = new Set(["answer", "decline", "hangup", "route", "read"])
const DEFAULT_HISTORY = 20

function positiveInteger(value: string | true | undefined, name: string): number | undefined {
  if (value === undefined) return undefined
  const number = Number(value)
  if (!Number.isSafeInteger(number) || number < 1) throw new CommandFailure("usage", `${name} is a positive whole number`)
  return number
}

/** The kernel's `Call` command for `chariox call ACTION [CALL_ID|NUMBER]`. */
export function callCommandOf({ flags, positionals }: Parsed): Record<string, unknown> {
  const [action, target] = positionals as [string, string | undefined]
  if (NEEDS_CALL.has(action) && !target) throw new CommandFailure("usage", `call ${action} needs the CALL_ID from call status`)
  if (!NEEDS_CALL.has(action) && action !== "place" && target) throw new CommandFailure("usage", usageOf("call"))
  const routeFlags = flags.has("--muted") || flags.has("--speaker")
  if (routeFlags && action !== "route") throw new CommandFailure("usage", "--muted and --speaker belong to call route")
  if ((flags.has("--limit") || flags.has("--before")) && action !== "history") throw new CommandFailure("usage", "--limit and --before belong to call history")
  switch (action) {
    case "status": return { op: "status" }
    case "answer": return { op: "answer", call_id: target, handler: { kind: "person" } }
    case "decline": return { op: "decline", call_id: target }
    case "hangup": return { op: "hangup", call_id: target }
    case "route": return { op: "set_audio_route", call_id: target, muted: flags.has("--muted"), speaker: flags.has("--speaker") }
    case "read": return { op: "read", call_id: target, after_seq: 0 }
    case "history": {
      const before = positiveInteger(flags.get("--before"), "--before")
      return { op: "history", limit: positiveInteger(flags.get("--limit"), "--limit") ?? DEFAULT_HISTORY, ...before === undefined ? {} : { before_ms: before } }
    }
    case "place":
      if (!target) throw new CommandFailure("usage", "call place needs the NUMBER to dial")
      return { op: "place", number: target, handler: { kind: "person" } }
    default: throw new CommandFailure("usage", usageOf("call"))
  }
}

export async function runCall(parsed: Parsed, send: SendRequest): Promise<unknown> {
  const reply = await send({ Call: { command: callCommandOf(parsed) } }) as { Call: { result: unknown } }
  return reply.Call.result
}

export async function runCallCommand(argv: string[]): Promise<boolean> {
  if (argv[0] !== "call") return false
  let kernel: string | undefined
  try {
    if (wantsHelp(argv.slice(1))) { console.log(usageOf("call")); return true }
    const parsed = parseArguments("call", argv.slice(1))
    kernel = parsed.flags.get("--kernel") as string | undefined
    const socket = parsed.flags.get("--socket") as string | undefined
    const result = await withAgentKernel({ socket, kernel }, send => runCall(parsed, send))
    console.log(JSON.stringify(result))
  } catch (error) { reportFailure(error, kernel ?? null) }
  return true
}

import type { SendRequest } from "./kernel-files.js"
import { CommandFailure } from "./agent-command-table.js"
import { reportFailure, withAgentKernel } from "./kernels-command.js"

export const VOICE_USAGE = [
  "Usage: chariox voice ACTION [CONVERSATION_ID] [--kernel NAME] [--socket PATH]",
  "  conversations                       your open live voice conversations (started with Talk on a device, or by an agent)",
  "  end CONVERSATION_ID                 end a conversation",
  "  speaker CONVERSATION_ID on|off      off: no voice audio, the conversation goes on in captions",
].join("\n")

const VALUE_FLAGS = new Set(["--kernel", "--socket"])

export type VoiceArguments = { action: string; positionals: string[]; flags: Map<string, string> }

export function parseVoiceArguments(argv: readonly string[]): VoiceArguments {
  const flags = new Map<string, string>()
  const positionals: string[] = []
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]!
    if (!arg.startsWith("--")) { positionals.push(arg); continue }
    const value = VALUE_FLAGS.has(arg) ? argv[++i] : undefined
    if (value === undefined || flags.has(arg)) throw new CommandFailure("usage", VOICE_USAGE)
    if (!value.trim()) throw new CommandFailure("usage", `${arg} must not be empty`)
    flags.set(arg, value)
  }
  const [action, ...rest] = positionals
  if (!action) throw new CommandFailure("usage", VOICE_USAGE)
  return { action, positionals: rest, flags }
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function ownRecord(value: unknown, key: string): Record<string, unknown> | undefined {
  if (!isPlainRecord(value) || !Object.hasOwn(value, key)) return undefined
  const child = value[key]
  return isPlainRecord(child) ? child : undefined
}

/** The kernel's `VoiceConversation` command for `chariox voice ACTION`. */
export function voiceCommandOf({ action, positionals }: VoiceArguments): Record<string, unknown> {
  switch (action) {
    case "conversations":
      if (positionals.length) throw new CommandFailure("usage", VOICE_USAGE)
      return { op: "list" }
    case "end":
      if (positionals.length !== 1 || !positionals[0]?.trim()) throw new CommandFailure("usage", "voice end needs the CONVERSATION_ID from voice conversations")
      return { op: "end", conversation_id: positionals[0] }
    case "speaker": {
      const [conversationId, state] = positionals
      if (positionals.length !== 2 || !conversationId?.trim() || (state !== "on" && state !== "off")) throw new CommandFailure("usage", "voice speaker CONVERSATION_ID on|off")
      return { op: "set_speaker", conversation_id: conversationId, speaker: state === "on" }
    }
    default:
      throw new CommandFailure("usage", VOICE_USAGE)
  }
}

export async function runVoice(parsed: VoiceArguments, send: SendRequest): Promise<unknown> {
  const reply = await send({ VoiceConversation: { command: voiceCommandOf(parsed) } })
  const conversation = ownRecord(reply, "VoiceConversation")
  if (!conversation || !Object.hasOwn(conversation, "result")) {
    throw new CommandFailure("kernel_error", "the machine returned an unexpected voice conversation response")
  }
  return conversation.result
}

export async function runVoiceCommand(argv: readonly string[]): Promise<boolean> {
  if (argv[0] !== "voice") return false
  let kernel: string | undefined
  try {
    if (argv.length === 1 || ["--help", "-h", "help"].includes(argv[1]!)) { console.log(VOICE_USAGE); return true }
    const parsed = parseVoiceArguments(argv.slice(1))
    voiceCommandOf(parsed)
    kernel = parsed.flags.get("--kernel")
    const socket = parsed.flags.get("--socket")
    const result = await withAgentKernel({ socket, kernel }, send => runVoice(parsed, send))
    console.log(JSON.stringify(result))
  } catch (error) {
    reportFailure(error, kernel ?? null)
  }
  return true
}

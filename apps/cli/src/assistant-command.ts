import type { AssistantsRequest, AssistantsResult, AssistantView } from "@chariox/kernel-client/kernel-types"
import { promptSubmittedPayloadFromResponse } from "@chariox/kernel-client/prompt-submission"
import { CommandFailure, familyUsageOf, parseArguments, usageOf, wantsHelp } from "./agent-command-table.js"
import { assistantsMinimumProtocolVersion, assistantsRequest, attachToSessionRequest, detachFromSessionRequest, submitPromptRequest } from "./ipc-requests.js"
import type { SendRequest } from "./kernel-files.js"
import { reportFailure, withAgentKernel } from "./kernels-command.js"
import { KernelProtocolMinimumError, withProtocolMinimum } from "./protocol-minimum-diagnostic.js"

export const ASSISTANT_VERBS = ["list", "new", "default", "rename", "delete", "prompt"] as const
export type AssistantVerb = typeof ASSISTANT_VERBS[number]

const CLIENT_ID = "chariox-cli-assistant"

// The table's usage stops at the arguments; the prompt's text follows `--`.
function verbUsage(verb: AssistantVerb): string {
  return verb === "prompt" ? `${usageOf("assistant prompt")} -- TEXT...` : usageOf(`assistant ${verb}`)
}

async function assistants(send: SendRequest, action: AssistantsRequest): Promise<AssistantsResult> {
  try {
    const response = await withProtocolMinimum(() => send(assistantsRequest(action)), {
      capability: "Assistants", requestVariant: "Assistants", minimumProtocolVersion: assistantsMinimumProtocolVersion,
    }) as { Assistants?: { result?: AssistantsResult } }
    const result = response.Assistants?.result
    if (!result) throw new CommandFailure("kernel_error", "the machine returned an unexpected assistants answer")
    return result
  } catch (error) {
    if (error instanceof KernelProtocolMinimumError) throw new CommandFailure("kernel_incompatible", error.message)
    throw error
  }
}

function changed(result: AssistantsResult): AssistantView {
  if (result.kind !== "created" && result.kind !== "updated") throw new CommandFailure("kernel_error", `the machine answered ${result.kind} instead of the assistant`)
  return result.assistant
}

async function listed(send: SendRequest): Promise<readonly AssistantView[]> {
  const result = await assistants(send, { action: "list" })
  if (result.kind !== "listed") throw new CommandFailure("kernel_error", `the machine answered ${result.kind} instead of its assistants`)
  return result.assistants
}

async function promptAssistant(assistantId: string | undefined, text: string, send: SendRequest) {
  const all = await listed(send)
  const assistant = assistantId === undefined ? all.find(entry => entry.is_default) : all.find(entry => entry.assistant_id === assistantId)
  if (!assistant) {
    throw new CommandFailure("usage", assistantId === undefined
      ? "this machine has no default assistant; make one with chariox assistant new --provider PROVIDER --default"
      : `no assistant ${assistantId} on this machine; chariox assistant list shows them`)
  }
  const { session_id, agent_id } = assistant.thread
  const attached = await send(attachToSessionRequest(session_id, CLIENT_ID)) as { SessionAttached?: { attachment?: { id?: string } } }
  const attachmentId = attached.SessionAttached?.attachment?.id
  if (!attachmentId) throw new CommandFailure("kernel_error", "the machine did not attach to the assistant's thread")
  const submitted = await send(submitPromptRequest(session_id, attachmentId, agent_id, text, [])) as Record<string, unknown>
  if (!promptSubmittedPayloadFromResponse(submitted)) throw new CommandFailure("kernel_error", "the machine did not confirm the prompt")
  // The prompt is queued on the thread; the attachment was only needed to submit it. A failed detach
  // must not report the queued prompt as failed: a retry would send it twice.
  await send(detachFromSessionRequest(attachmentId)).catch(() => undefined)
  return { assistant_id: assistant.assistant_id, session_id, agent_id, submitted: true }
}

function text(flags: Map<string, string | true>, name: string): string | undefined {
  const value = flags.get(name) as string | undefined
  if (value !== undefined && !value.trim()) throw new CommandFailure("usage", `${name} must not be empty`)
  return value
}

/** One verb against one machine; `prompt` is the text after `--`. */
export async function runAssistantVerb(
  verb: AssistantVerb,
  { flags, positionals }: ReturnType<typeof parseArguments>,
  prompt: readonly string[],
  send: SendRequest,
): Promise<unknown> {
  const [id, name] = positionals
  switch (verb) {
    case "list":
      return { assistants: await listed(send) }
    case "new": {
      const provider = text(flags, "--provider")
      if (!provider) throw new CommandFailure("usage", usageOf("assistant new"))
      const model = text(flags, "--model")
      const account = text(flags, "--account")
      const effort = text(flags, "--effort")
      const label = text(flags, "--name")
      return changed(await assistants(send, {
        action: "create", provider,
        ...(model ? { model } : {}), ...(account ? { account_profile: account } : {}), ...(effort ? { effort } : {}),
        ...(label ? { name: label } : {}), make_default: flags.has("--default"),
      }))
    }
    case "default":
      return changed(await assistants(send, { action: "set_default", assistant_id: id! }))
    case "rename":
      return changed(await assistants(send, { action: "rename", assistant_id: id!, name: name! }))
    case "delete": {
      const result = await assistants(send, { action: "delete", assistant_id: id! })
      if (result.kind !== "deleted") throw new CommandFailure("kernel_error", `the machine answered ${result.kind} instead of deleting the assistant`)
      return { assistant_id: result.assistant_id, deleted: true }
    }
    case "prompt": {
      const words = prompt.join(" ")
      if (!words.trim()) throw new CommandFailure("usage", verbUsage("prompt"))
      return promptAssistant(id, words, send)
    }
  }
}

export async function runAssistantCommand(argv: readonly string[]): Promise<boolean> {
  if (argv[0] !== "assistant") return false
  const verb = ASSISTANT_VERBS.find(name => name === argv[1])
  const split = argv.indexOf("--")
  const options = split < 0 ? argv.slice(2) : argv.slice(2, split)
  const prompt = split < 0 ? [] : argv.slice(split + 1)
  if (wantsHelp(argv.slice(1))) {
    console.log(verb ? verbUsage(verb) : familyUsageOf("assistant", ASSISTANT_VERBS))
    return true
  }
  let kernel: string | undefined
  try {
    if (!verb) throw new CommandFailure("usage", familyUsageOf("assistant", ASSISTANT_VERBS))
    if (verb !== "prompt" && split >= 0) throw new CommandFailure("usage", verbUsage(verb))
    const parsed = parseArguments(`assistant ${verb}`, options)
    kernel = parsed.flags.get("--kernel") as string | undefined
    const socket = parsed.flags.get("--socket") as string | undefined
    const result = await withAgentKernel({ socket, kernel }, send => runAssistantVerb(verb, parsed, prompt, send))
    console.log(JSON.stringify(result))
  } catch (error) {
    reportFailure(error, kernel ?? null)
  }
  return true
}

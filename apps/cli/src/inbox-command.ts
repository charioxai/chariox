// Row 1247: `chariox inbox list|show|read|unread|dismiss|act|clear`, the person's Notification Center on every
// machine they own, for an outside agent with an access grant (and, through the same functions, the
// `chariox events-mcp` tools). Each action goes to the machine that holds the card, as the request the center sends.
import { CommandFailure, familyUsageOf, parseArguments, usageOf, wantsHelp } from "./agent-command-table.js"
import {
  actionRequest, clearRequests, listInboxCardsRequest, locate, machineCardsOf, mergeMachines, orderedRows, rowOf, groupKey,
  type InboxFilter, type InboxSection, type MachineCards, type Unavailable,
} from "./inbox-model.js"
import { kernelTargetOf, reportFailure, sendRequest, withAgentKernel } from "./kernels-command.js"

/** One request to this machine (`kernel` absent), to one other kernel, or to "all" of them. */
export type InboxSend = (body: Record<string, unknown>, kernel?: string) => Promise<unknown>

export const INBOX_VERBS = ["list", "show", "read", "unread", "dismiss", "act", "clear"] as const
export type InboxVerb = typeof INBOX_VERBS[number]
const ORIGINS = ["room_agent", "assistant", "app", "chariox"]
const SECTIONS: readonly InboxSection[] = ["needs_you", "apps", "information"]

type Inbox = { hereId: string; machines: MachineCards[]; unavailable: Unavailable[] }

/** Every machine's shown cards; `machine` keeps to one. A machine that cannot answer is named with its reason. */
export async function readInbox(send: InboxSend, filter: InboxFilter, machine?: string | undefined): Promise<Inbox> {
  const request = listInboxCardsRequest(filter)
  const here = machineCardsOf(null, await send(request))
  if (machine && machine !== "all") {
    if (machine === here.machine || machine === here.kernelId) return { hereId: here.kernelId, machines: [here], unavailable: [] }
    return { hereId: here.kernelId, machines: [machineCardsOf(machine, await send(request, machine))], unavailable: [] }
  }
  try {
    return { hereId: here.kernelId, ...mergeMachines(here, await send(request, "all")) }
  } catch (error) {
    // No gateway here (no relay link): this machine still answers, and the answer says what is missing.
    return { hereId: here.kernelId, machines: [here], unavailable: [{ machine: "other machines", reason: error instanceof Error ? error.message : String(error) }] }
  }
}

function routeOf(inbox: Inbox, machine: MachineCards): string | undefined {
  return machine.kernelId === inbox.hereId ? undefined : machine.kernelId
}

type Maybe<T> = T | undefined
export type InboxArguments = { verb: InboxVerb; cardId?: Maybe<string>; choice?: Maybe<string>; group?: Maybe<string>; reply?: Maybe<string>; machine?: Maybe<string>; filter?: Maybe<InboxFilter> }

export async function runInbox(args: InboxArguments, send: InboxSend): Promise<unknown> {
  if (args.verb === "list") {
    const inbox = await readInbox(send, args.filter ?? {}, args.machine)
    return { cards: orderedRows(inbox.machines).map(rowOf), unavailable: inbox.unavailable }
  }
  if (args.verb === "clear") {
    const inbox = await readInbox(send, {}, args.machine)
    const changed = []
    for (const { machine, cardIds } of clearRequests(inbox.machines, args.group!)) {
      await send({ SetInboxCardState: { card_ids: cardIds, change: { dismiss: {} } } }, routeOf(inbox, machine))
      changed.push({ machine: machine.machine, card_ids: cardIds })
    }
    return { changed }
  }
  const cardId = args.cardId!
  const inbox = await readInbox(send, { card_id: cardId }, args.machine)
  const { machine, entry } = locate(inbox.machines, inbox.unavailable, cardId)
  if (args.verb === "show") return { machine: machine.machine, group: groupKey(machine.machine, entry), section: entry.section, card: entry.card, actions: entry.actions }
  const choice = args.verb === "act" ? args.choice! : args.verb
  const request = actionRequest(entry, choice, args.reply)
  const answer = await send(request, routeOf(inbox, machine))
  return { machine: machine.machine, card_id: cardId, done: choice, answer: "RespondToInteraction" in request ? answer : null }
}

export function inboxFilterOf(flags: Map<string, string | true>): InboxFilter {
  const origin = flags.get("--origin") as string | undefined
  const section = flags.get("--section") as InboxSection | undefined
  if (origin !== undefined && !ORIGINS.includes(origin)) throw new CommandFailure("usage", `--origin is one of ${ORIGINS.join(", ")}`)
  if (section !== undefined && !SECTIONS.includes(section)) throw new CommandFailure("usage", `--section is one of ${SECTIONS.join(", ")}`)
  const app = flags.get("--app") as string | undefined
  return { ...origin ? { origin } : {}, ...app ? { app_id: app } : {}, ...section ? { section } : {}, ...flags.has("--unread") ? { unread: true as const } : {} }
}

function isVerb(value: string | undefined): value is InboxVerb {
  return INBOX_VERBS.some(verb => verb === value)
}

/** `chariox inbox ...`. */
export async function runInboxCommand(argv: readonly string[]): Promise<boolean> {
  if (argv[0] !== "inbox") return false
  let kernel: string | undefined
  try {
    const verb = argv[1]
    if (!isVerb(verb)) {
      const usage = familyUsageOf("inbox", INBOX_VERBS)
      if (verb === "--help" || verb === undefined) { console.log(usage); return true }
      throw new CommandFailure("usage", usage)
    }
    const name = `inbox ${verb}`
    const rest = argv.slice(2)
    if (wantsHelp(rest)) { console.log(usageOf(name)); return true }
    const { flags, positionals } = parseArguments(name, rest)
    if (positionals.some(value => value.trim() === "")) throw new CommandFailure("usage", usageOf(name))
    const socket = flags.get("--socket") as string | undefined
    kernel = flags.get("--kernel") as string | undefined
    const send: InboxSend = (body, target) => target
      ? sendRequest(body, { socket, kernel: kernelTargetOf([target]), timeoutSeconds: 30 })
      : withAgentKernel({ socket, timeoutSeconds: 30 }, send => send(body))
    const args: InboxArguments = {
      verb,
      machine: kernel,
      ...verb === "list" ? { filter: inboxFilterOf(flags) } : {},
      ...verb === "clear" ? { group: positionals[0] } : { cardId: positionals[0] },
      ...verb === "act" ? { choice: positionals[1], reply: flags.get("--reply") as string | undefined } : {},
    }
    console.log(JSON.stringify(await runInbox(args, send), null, 2))
  } catch (error) {
    reportFailure(error, kernel ?? null)
  }
  return true
}

// Row 1247: `chariox inbox list|show|read|unread|dismiss|act|clear`, the person's Notification Center on every
// machine they own, for an outside agent with an access grant (and, through the same functions, the
// `chariox events-mcp` tools). Each action goes to the machine that holds the card, as the request the center sends.
import { CommandFailure, familyUsageOf, parseArguments, usageOf, wantsHelp } from "./agent-command-table.js"
import {
  actionName, actionRequest, clearRequests, groupKey, listInboxCardsRequest, locate, machineCardsOf, orderedRows, otherMachines, rowOf,
  type InboxFilter, type InboxSection, type MachineCards, type Unavailable,
} from "./inbox-model.js"
import { kernelTargetOf, reportFailure, sendRequest, withKernel } from "./kernels-command.js"

/** One request to this machine (`kernel` absent), to one other kernel, or to "all" of them. */
export type InboxSend = (body: Record<string, unknown>, kernel?: string) => Promise<unknown>

export const INBOX_VERBS = ["list", "show", "read", "unread", "dismiss", "act", "clear"] as const
export type InboxVerb = typeof INBOX_VERBS[number]
const ORIGINS = ["room_agent", "assistant", "app", "chariox"]
const SECTIONS: readonly InboxSection[] = ["needs_you", "apps", "information"]
/** The person's own state changes, the same request the kernel tool's mark_read, mark_unread and dismiss send. */
const CHANGES = { read: { read: { read: true } }, unread: { read: { read: false } }, dismiss: { dismiss: {} } } as const

type Inbox = { machines: MachineCards[]; unavailable: Unavailable[] }

/** This machine's shown cards and, through the gateway, every other machine's; `machine` keeps to one. A machine that cannot answer is named with its reason. */
export async function readInbox(send: InboxSend, filter: InboxFilter, machine?: string | undefined): Promise<Inbox> {
  const request = listInboxCardsRequest(filter)
  if (machine && machine !== "all") {
    // The gateway's rules decide which kernel a name means; this machine's own name or id means it only when they know no kernel by it.
    try {
      return { machines: [machineCardsOf(machine, machine, await send(request, machine))], unavailable: [] }
    } catch (error) {
      const here = machineCardsOf(undefined, undefined, await send(request))
      if (machine === here.machine || machine === here.kernelId) return { machines: [here], unavailable: [] }
      throw error
    }
  }
  // For an access-grant holder the gateway's "all" is the other kernels, so this machine is asked too, at the same time.
  const [local, all] = await Promise.allSettled([send(request), send(request, "all")])
  if (local.status === "rejected") throw local.reason
  const here = machineCardsOf(undefined, undefined, local.value)
  if (all.status === "rejected") {
    // No gateway here (no relay link): this machine still answers, and the answer says what is missing.
    return { machines: [here], unavailable: [{ machine: "other machines", reason: all.reason instanceof Error ? all.reason.message : String(all.reason) }] }
  }
  const others = otherMachines(here, all.value)
  return { machines: [here, ...others.machines], unavailable: others.unavailable }
}

type Maybe<T> = T | undefined
export type InboxArguments = { verb: InboxVerb; cardId?: Maybe<string>; choice?: Maybe<string>; group?: Maybe<string>; reply?: Maybe<string>; machine?: Maybe<string>; filter?: Maybe<InboxFilter> }

export async function runInbox(args: InboxArguments, send: InboxSend): Promise<unknown> {
  if (args.verb === "list") {
    const inbox = await readInbox(send, args.filter ?? {}, args.machine)
    const mutes = inbox.machines.flatMap(machine => machine.mutes.map(mute => ({ machine: machine.machine, ...mute })))
    return { cards: orderedRows(inbox.machines).map(rowOf), mutes, unavailable: inbox.unavailable }
  }
  if (args.verb === "clear") {
    const inbox = await readInbox(send, {}, args.machine)
    // One request per machine, all at once; a machine that fails is named and the others still clear.
    const batches = clearRequests(inbox.machines, args.group!)
    const sent = await Promise.allSettled(batches.map(({ machine, cardIds }) => send({ SetInboxCardState: { card_ids: cardIds, change: CHANGES.dismiss } }, machine.route)))
    const cleared = [], failed = []
    for (const [index, { machine, cardIds }] of batches.entries()) {
      const result = sent[index]!
      if (result.status === "fulfilled") cleared.push({ machine: machine.machine, card_ids: cardIds })
      else failed.push({ machine: machine.machine, card_ids: cardIds, reason: result.reason instanceof Error ? result.reason.message : String(result.reason) })
    }
    return { cleared, failed }
  }
  const cardId = args.cardId!.trim()
  const inbox = await readInbox(send, { card_ids: [cardId] }, args.machine)
  const { machine, entry } = locate(inbox.machines, inbox.unavailable, cardId)
  if (args.verb === "show") return { machine: machine.machine, group: groupKey(machine.machine, entry), section: entry.section, card: entry.card, actions: entry.actions.map(actionName) }
  if (args.verb === "act") {
    const request = actionRequest(entry, args.choice!, args.reply)
    const answer = await send(request, machine.route)
    return { machine: machine.machine, card_id: cardId, done: args.choice!.trim(), answer: "RespondToInteraction" in request || "AnswerUserDomainInteraction" in request ? answer : null }
  }
  await send({ SetInboxCardState: { card_ids: [cardId], change: CHANGES[args.verb] } }, machine.route)
  return { machine: machine.machine, card_id: cardId, done: args.verb }
}

export function inboxFilterOf(flags: Map<string, string | true>): InboxFilter {
  const origin = flags.get("--origin") as string | undefined
  const section = flags.get("--section") as InboxSection | undefined
  if (origin !== undefined && !ORIGINS.includes(origin)) throw new CommandFailure("usage", `--origin is one of ${ORIGINS.join(", ")}`)
  if (section !== undefined && !SECTIONS.includes(section)) throw new CommandFailure("usage", `--section is one of ${SECTIONS.join(", ")}`)
  const app = flags.get("--app") as string | undefined
  return { ...origin ? { origin } : {}, ...app ? { app_id: app } : {}, ...section ? { section } : {}, ...flags.has("--unread") ? { unread: true as const } : {}, ...flags.has("--snoozed") ? { snoozed: true as const } : {} }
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
      : withKernel({ socket, timeoutSeconds: 30 }, send => send(body))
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

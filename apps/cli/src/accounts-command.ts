import { randomUUID } from "node:crypto"
import { CommandFailure, parseArguments, usageOf, wantsHelp } from "./agent-command-table.js"
import type { SendRequest } from "./kernel-files.js"
import { reportFailure, withAgentKernel } from "./kernels-command.js"

const LIST_TIMEOUT_SECONDS = 60
const COPY_TIMEOUT_SECONDS = 330
const USAGE = ["accounts list", "accounts offers", "accounts copy"].map(usageOf).join(" | ")

type Flags = Map<string, string | true>

export interface ProviderAccountCopyOffer {
  readonly source_kernel_id: string
  readonly source_machine_id: string
  readonly source_label: string
  readonly source_key_thumbprint: string
  readonly target_kernel_id: string
  readonly provider: string
  readonly account_profile: string
  readonly label: string
}

function timeoutOf(flags: Flags, fallback: number): number {
  const value = flags.get("--timeout")
  if (value === undefined) return fallback
  const seconds = Number(value)
  if (!Number.isFinite(seconds) || seconds <= 0) {
    throw new CommandFailure("usage", "--timeout needs a positive number of seconds")
  }
  return seconds
}

function nonEmpty(value: string | undefined, label: string): string {
  const trimmed = value?.trim() ?? ""
  if (!trimmed) throw new CommandFailure("usage", `${label} must not be empty`)
  return trimmed
}

function readOffers(response: unknown): readonly ProviderAccountCopyOffer[] {
  const listed = (response as { ProviderAccountCopyOffers?: { offers?: unknown } } | null)?.ProviderAccountCopyOffers?.offers
  if (!Array.isArray(listed)) {
    throw new CommandFailure("kernel_error", "kernel returned an unexpected account offers response")
  }
  return (listed as ProviderAccountCopyOffer[]).filter(
    offer => offer && typeof offer === "object" && offer.source_kernel_id !== offer.target_kernel_id,
  )
}

function formatOfferSummary(offer: ProviderAccountCopyOffer): string {
  return `${offer.provider}/${offer.account_profile} from ${offer.source_label} (${offer.source_kernel_id})`
}

export function resolveCopyOffer(
  offers: readonly ProviderAccountCopyOffer[],
  provider: string,
  accountProfile: string,
  from: string,
): ProviderAccountCopyOffer {
  const normalizedProvider = provider.toLowerCase()
  const normalizedFrom = from.toLowerCase()
  const byId = offers.filter(offer => offer.source_kernel_id === from)
  const fromMatches = byId.length > 0
    ? byId
    : offers.filter(offer => offer.source_label.toLowerCase() === normalizedFrom)

  const matchingSourceIds = [...new Set(fromMatches.map(offer => offer.source_kernel_id))]
  if (matchingSourceIds.length > 1) {
    throw new CommandFailure(
      "usage",
      `multiple kernels match --from "${from}": ${matchingSourceIds.join(", ")}. Pass the exact source kernel ID.`,
    )
  }

  const matched = fromMatches.filter(
    offer => offer.provider.toLowerCase() === normalizedProvider && offer.account_profile === accountProfile,
  )
  if (matched.length === 1) return matched[0]!
  if (matched.length > 1) {
    throw new CommandFailure(
      "usage",
      `multiple matching offers for ${provider}/${accountProfile} from ${from}; pass the exact source kernel ID`,
    )
  }

  if (offers.length === 0) {
    throw new CommandFailure(
      "not_found",
      `no copyable provider accounts are currently offered from "${from}" to the target kernel; connect both kernels under your account and try again`,
    )
  }
  const available = offers.slice(0, 8).map(formatOfferSummary).join(", ")
  throw new CommandFailure(
    "not_found",
    `account ${provider}/${accountProfile} is not offered from "${from}" (available: ${available})`,
  )
}

export async function runAccountsListRequest(
  { flags }: ReturnType<typeof parseArguments>,
  send: SendRequest,
) {
  const provider = flags.get("--provider")
  const response = await send({
    ListProviderAccountProfiles: { provider: typeof provider === "string" ? nonEmpty(provider, "--provider") : null },
  }) as { ProviderAccountProfilesListed?: { profiles?: unknown[] } }
  return { profiles: response.ProviderAccountProfilesListed?.profiles ?? [] }
}

export async function runAccountsOffersRequest(send: SendRequest) {
  const response = await send({ ListProviderAccountCopyOffers: {} })
  return { offers: readOffers(response) }
}

export async function runAccountsCopyRequest(
  { flags, positionals }: ReturnType<typeof parseArguments>,
  send: SendRequest,
  generateOperationId: () => string = randomUUID,
) {
  const provider = nonEmpty(positionals[0], "PROVIDER")
  const accountProfile = nonEmpty(positionals[1], "ACCOUNT_PROFILE")
  const from = nonEmpty(flags.get("--from") as string | undefined, "--from")
  const replace = flags.has("--replace")
  const operationId = flags.has("--operation-id")
    ? nonEmpty(flags.get("--operation-id") as string | undefined, "--operation-id")
    : generateOperationId()

  const offers = readOffers(await send({ ListProviderAccountCopyOffers: {} }))
  const offer = resolveCopyOffer(offers, provider, accountProfile, from)
  const response = await send({
    CopyProviderAccountFromKernel: {
      provider: offer.provider,
      account_profile: offer.account_profile,
      source_kernel_id: offer.source_kernel_id,
      source_key_thumbprint: offer.source_key_thumbprint,
      operation_id: operationId,
      replace,
    },
  }) as { ProviderAccountCopied?: unknown }
  return {
    copied: response.ProviderAccountCopied ?? response,
    source_kernel_id: offer.source_kernel_id,
    source_label: offer.source_label,
    target_kernel_id: offer.target_kernel_id,
    provider: offer.provider,
    account_profile: offer.account_profile,
    operation_id: operationId,
  }
}

export async function runAccountsCommand(argv: readonly string[]): Promise<boolean> {
  if (argv[0] !== "accounts") return false
  const sub = argv[1]
  const rest = argv.slice(2)
  if (!sub || wantsHelp([sub])) {
    console.log(USAGE)
    return true
  }
  if (!["list", "offers", "copy"].includes(sub)) {
    reportFailure(new CommandFailure("usage", USAGE))
    return true
  }
  const command = `accounts ${sub}`
  if (wantsHelp(rest)) {
    console.log(usageOf(command))
    return true
  }
  let targetKernel: string | undefined
  try {
    const parsed = parseArguments(command, rest)
    const { flags } = parsed
    const socket = flags.get("--socket") as string | undefined
    if (sub === "list") {
      targetKernel = flags.get("--kernel") as string | undefined
      const timeoutSeconds = timeoutOf(flags, LIST_TIMEOUT_SECONDS)
      if (flags.has("--provider")) nonEmpty(flags.get("--provider") as string | undefined, "--provider")
      const result = await withAgentKernel({ socket, kernel: targetKernel, timeoutSeconds }, send => runAccountsListRequest(parsed, send))
      console.log(JSON.stringify(result, null, 2))
    } else if (sub === "offers") {
      targetKernel = flags.get("--kernel") as string | undefined
      const timeoutSeconds = timeoutOf(flags, LIST_TIMEOUT_SECONDS)
      const result = await withAgentKernel({ socket, kernel: targetKernel, timeoutSeconds }, send => runAccountsOffersRequest(send))
      console.log(JSON.stringify(result, null, 2))
    } else {
      // Validate all copy inputs before opening a socket.
      nonEmpty(parsed.positionals[0], "PROVIDER")
      nonEmpty(parsed.positionals[1], "ACCOUNT_PROFILE")
      nonEmpty(flags.get("--from") as string | undefined, "--from")
      if (flags.has("--operation-id")) nonEmpty(flags.get("--operation-id") as string | undefined, "--operation-id")
      targetKernel = flags.get("--to") as string | undefined
      const timeoutSeconds = timeoutOf(flags, COPY_TIMEOUT_SECONDS)
      const result = await withAgentKernel({ socket, kernel: targetKernel, timeoutSeconds }, send => runAccountsCopyRequest(parsed, send))
      console.log(JSON.stringify(result, null, 2))
    }
  } catch (error) {
    reportFailure(error, targetKernel ?? null)
  }
  return true
}

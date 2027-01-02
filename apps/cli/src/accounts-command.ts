import { randomUUID } from "node:crypto"
import { CommandFailure, parseArguments, usageOf, wantsHelp } from "./agent-command-table.js"
import type { SendRequest } from "./kernel-files.js"
import { reportFailure, withAgentKernel } from "./kernels-command.js"

const LIST_TIMEOUT_SECONDS = 60
// Kernel gateway deadline for CopyProviderAccountFromKernel is 450s (300s consent + 140s peer copy).
export const COPY_TIMEOUT_SECONDS = 450
const USAGE = [
  "accounts list",
  "accounts rename",
  "accounts mode",
  "accounts set-default",
  "accounts remove",
  "accounts use-on",
  "accounts offers",
  "accounts copy",
].map(usageOf).join(" | ")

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

export interface ProviderAccountCopyReceipt {
  readonly operation_id: string
  readonly provider: string
  readonly source_profile_id: string
  readonly target_kernel_id: string
  readonly account_profile: string
}

export interface ProviderAccountCopyWait {
  readonly operation_id: string
  readonly source_kernel_id: string
  readonly target_kernel_id: string
  readonly target_label: string
  readonly expires_at_ms: number
}

export interface AccountsCopyOptions {
  readonly generateOperationId?: () => string
  readonly resolveSourceSelfOffer?: (
    from: string,
    provider: string,
    accountProfile: string,
  ) => Promise<ProviderAccountCopyOffer | null>
}

interface GatewayKernelEntry {
  readonly name?: string
  readonly kernel_id?: string
  readonly label?: string
  readonly machine_alias?: string | null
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

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function readOwnProperty(record: unknown, key: string): unknown {
  return isPlainRecord(record) && Object.hasOwn(record, key) ? record[key] : undefined
}

function readAllOffers(response: unknown): readonly ProviderAccountCopyOffer[] {
  const payload = readOwnProperty(response, "ProviderAccountCopyOffers")
  const listed = readOwnProperty(payload, "offers")
  if (!Array.isArray(listed)) {
    throw new CommandFailure("kernel_error", "kernel returned an unexpected account offers response")
  }
  return listed.filter((offer): offer is ProviderAccountCopyOffer =>
    isPlainRecord(offer)
    && typeof offer.source_kernel_id === "string"
    && typeof offer.target_kernel_id === "string"
    && typeof offer.source_label === "string"
    && typeof offer.provider === "string"
    && typeof offer.account_profile === "string",
  )
}

function readOffers(response: unknown): readonly ProviderAccountCopyOffer[] {
  return readAllOffers(response).filter(offer => offer.source_kernel_id !== offer.target_kernel_id)
}

function formatOfferSummary(offer: ProviderAccountCopyOffer): string {
  return `${offer.provider}/${offer.account_profile} from ${offer.source_label} (${offer.source_kernel_id})`
}

function matchOffersFrom(offers: readonly ProviderAccountCopyOffer[], from: string): readonly ProviderAccountCopyOffer[] {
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
  return fromMatches
}

export function resolveCopyOffer(
  offers: readonly ProviderAccountCopyOffer[],
  provider: string,
  accountProfile: string,
  from: string,
): ProviderAccountCopyOffer {
  const normalizedProvider = provider.toLowerCase()
  const fromMatches = matchOffersFrom(offers, from)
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

function validateCopyReceipt(
  offer: ProviderAccountCopyOffer,
  operationId: string,
  receipt: unknown,
): ProviderAccountCopyReceipt {
  if (
    !isPlainRecord(receipt)
    || readOwnProperty(receipt, "operation_id") !== operationId
    || readOwnProperty(receipt, "provider") !== offer.provider
    || readOwnProperty(receipt, "target_kernel_id") !== offer.target_kernel_id
    || readOwnProperty(receipt, "source_profile_id") !== offer.account_profile
    || typeof readOwnProperty(receipt, "account_profile") !== "string"
    || (readOwnProperty(receipt, "account_profile") as string).length === 0
  ) {
    throw new CommandFailure("kernel_error", "kernel did not confirm this login copy")
  }
  return receipt as unknown as ProviderAccountCopyReceipt
}

function validateCopyWait(
  offer: ProviderAccountCopyOffer,
  operationId: string,
  wait: unknown,
): ProviderAccountCopyWait {
  const expiresAtMs = readOwnProperty(wait, "expires_at_ms")
  if (
    !isPlainRecord(wait)
    || readOwnProperty(wait, "operation_id") !== operationId
    || readOwnProperty(wait, "source_kernel_id") !== offer.source_kernel_id
    || readOwnProperty(wait, "target_kernel_id") !== offer.target_kernel_id
    || typeof readOwnProperty(wait, "target_label") !== "string"
    || typeof expiresAtMs !== "number"
    || !Number.isFinite(expiresAtMs)
  ) {
    throw new CommandFailure("kernel_error", "kernel did not confirm this login copy")
  }
  return wait as unknown as ProviderAccountCopyWait
}

function readDaemonId(response: unknown): string | null {
  const status = readOwnProperty(readOwnProperty(response, "RelayStatus"), "status")
  const id = readOwnProperty(status, "daemon_id")
  return typeof id === "string" && id.trim().length > 0 ? id : null
}

/** Without its relay connection a kernel lists only its own accounts, so the list says nothing about other machines. */
function waitsForRelayConnection(response: unknown): boolean {
  const status = readOwnProperty(readOwnProperty(response, "RelayStatus"), "status")
  return readOwnProperty(status, "configured") === true && readOwnProperty(status, "connected") === false
}

function findMatchingSelfOffer(
  response: unknown,
  provider: string,
  accountProfile: string,
): ProviderAccountCopyOffer | null {
  const normalizedProvider = provider.toLowerCase()
  const selfOffers = readAllOffers(response).filter(offer => offer.source_kernel_id === offer.target_kernel_id)
  return selfOffers.find(
    offer => offer.provider.toLowerCase() === normalizedProvider && offer.account_profile === accountProfile,
  ) ?? null
}

function matchGatewayKernelId(kernels: readonly GatewayKernelEntry[], from: string): string | null {
  const exact = kernels.filter(kernel => kernel.kernel_id === from)
  if (exact.length === 1 && exact[0]?.kernel_id) return exact[0].kernel_id
  const normalized = from.toLowerCase()
  const matched = kernels.filter(kernel =>
    kernel.name?.toLowerCase() === normalized
    || kernel.label?.toLowerCase() === normalized
    || kernel.machine_alias?.toLowerCase() === normalized,
  )
  const ids = [...new Set(matched.map(kernel => kernel.kernel_id).filter((id): id is string => Boolean(id)))]
  if (ids.length > 1) {
    throw new CommandFailure(
      "usage",
      `multiple kernels match --from "${from}": ${ids.join(", ")}. Pass the exact source kernel ID.`,
    )
  }
  return ids[0] ?? null
}

function makeSourceSelfOfferResolver(socket: string | undefined, timeoutSeconds: number) {
  return async (from: string, provider: string, accountProfile: string): Promise<ProviderAccountCopyOffer | null> => {
    const normalizedFrom = from.toLowerCase()
    let lookup: { kind: "offer"; offer: ProviderAccountCopyOffer | null } | { kind: "remote"; kernel: string }
    try {
      lookup = await withAgentKernel({ socket, timeoutSeconds: Math.min(timeoutSeconds, LIST_TIMEOUT_SECONDS) }, async localSend => {
        const status = (await localSend({ RelayStatus: null }) as {
          RelayStatus?: { status?: { daemon_id?: string; machine_alias?: string | null } }
        } | null)?.RelayStatus?.status
        if (status?.daemon_id === from || status?.machine_alias?.toLowerCase() === normalizedFrom) {
          return { kind: "offer" as const, offer: findMatchingSelfOffer(await localSend({ ListProviderAccountCopyOffers: {} }), provider, accountProfile) }
        }
        const listed = (await localSend({ ListGatewayKernels: {} }) as {
          GatewayKernelsListed?: { kernels?: GatewayKernelEntry[] }
        } | null)?.GatewayKernelsListed?.kernels ?? []
        return { kind: "remote" as const, kernel: matchGatewayKernelId(listed, from) ?? from }
      })
    } catch (error) {
      if (error instanceof CommandFailure && error.code === "usage") throw error
      return null
    }
    if (lookup.kind === "offer") return lookup.offer
    try {
      return await withAgentKernel(
        { socket, kernel: lookup.kernel, timeoutSeconds: Math.min(timeoutSeconds, LIST_TIMEOUT_SECONDS) },
        async sourceSend => findMatchingSelfOffer(await sourceSend({ ListProviderAccountCopyOffers: {} }), provider, accountProfile),
      )
    } catch {
      return null
    }
  }
}

export async function runAccountsListRequest(
  { flags }: ReturnType<typeof parseArguments>,
  send: SendRequest,
) {
  const provider = flags.get("--provider")
  const response = await send({
    ListProviderAccountProfiles: { provider: typeof provider === "string" ? nonEmpty(provider, "--provider") : null },
  }) as { ProviderAccountProfilesListed?: { profiles?: unknown } } | null
  const profiles = response?.ProviderAccountProfilesListed?.profiles
  if (!Array.isArray(profiles)) {
    throw new CommandFailure("kernel_error", "kernel returned an unexpected account list response")
  }
  return { profiles }
}

export interface ProviderAccountCopyUnavailablePeer {
  machine_id: string
  kernel_ids?: string[]
  peer_label: string
  code: string
  message: string
}

function readUnavailablePeers(response: unknown): readonly ProviderAccountCopyUnavailablePeer[] {
  const peers = readOwnProperty(readOwnProperty(response, "ProviderAccountCopyOffers"), "unavailable_peers")
  if (!Array.isArray(peers)) return []
  return peers.filter(
    (peer): peer is ProviderAccountCopyUnavailablePeer =>
      isPlainRecord(peer)
      && typeof peer.machine_id === "string"
      && typeof peer.peer_label === "string"
      && typeof peer.code === "string"
      && typeof peer.message === "string",
  )
}

function matchUnavailablePeerFrom(
  peers: readonly ProviderAccountCopyUnavailablePeer[],
  from: string,
): ProviderAccountCopyUnavailablePeer | null {
  const exact = peers.find(
    peer =>
      peer.machine_id === from
      || Boolean(Array.isArray(peer.kernel_ids) && peer.kernel_ids.includes(from)),
  )
  if (exact) return exact
  const normalized = from.toLowerCase()
  return peers.find(peer => peer.peer_label.toLowerCase() === normalized) ?? null
}

export async function runAccountsRenameRequest(
  { flags, positionals }: ReturnType<typeof parseArguments>,
  send: SendRequest,
) {
  const provider = nonEmpty(positionals[0], "PROVIDER")
  const accountProfile = nonEmpty(positionals[1], "ACCOUNT_PROFILE")
  const label = nonEmpty(positionals[2], "NEW_NAME")
  const everywhere = !flags.has("--this-machine")
  const response = await send({
    RenameProviderAccountProfile: {
      provider,
      account_profile: accountProfile,
      label,
      everywhere,
    },
  }) as { ProviderAccountProfile?: { profile?: unknown } } | null
  const profile = response?.ProviderAccountProfile?.profile
  if (!isPlainRecord(profile)) {
    throw new CommandFailure("kernel_error", "kernel returned an unexpected account rename response")
  }
  return { profile, everywhere }
}

export async function runAccountsModeRequest(
  { flags, positionals }: ReturnType<typeof parseArguments>,
  send: SendRequest,
) {
  const accountProfile = nonEmpty(positionals[0], "ACCOUNT_PROFILE")
  const rawMode = nonEmpty(positionals[1], "MODE").toLowerCase()
  if (rawMode !== "standard" && rawMode !== "interactive") {
    throw new CommandFailure("usage", "MODE must be `standard` or `interactive`")
  }
  const everywhere = !flags.has("--this-machine")
  const response = await send({
    SetProviderAccountClaudeMode: {
      provider: "claude",
      account_profile: accountProfile,
      claude_mode: rawMode,
      everywhere,
    },
  }) as { ProviderAccountProfile?: { profile?: unknown } } | null
  const profile = response?.ProviderAccountProfile?.profile
  if (!isPlainRecord(profile)) {
    throw new CommandFailure("kernel_error", "kernel returned an unexpected account mode response")
  }
  return { profile, mode: rawMode, everywhere }
}

export async function runAccountsSetDefaultRequest(
  { positionals }: ReturnType<typeof parseArguments>,
  send: SendRequest,
) {
  const provider = nonEmpty(positionals[0], "PROVIDER")
  const accountProfile = nonEmpty(positionals[1], "ACCOUNT_PROFILE")
  const response = await send({
    SetDefaultProviderAccountProfile: {
      provider,
      account_profile: accountProfile,
    },
  }) as { ProviderAccountProfile?: { profile?: unknown } } | null
  const profile = response?.ProviderAccountProfile?.profile
  if (!isPlainRecord(profile)) {
    throw new CommandFailure("kernel_error", "kernel returned an unexpected set-default response")
  }
  return { profile }
}

export async function runAccountsRemoveRequest(
  { positionals }: ReturnType<typeof parseArguments>,
  send: SendRequest,
) {
  const provider = nonEmpty(positionals[0], "PROVIDER")
  const accountProfile = nonEmpty(positionals[1], "ACCOUNT_PROFILE")
  const response = await send({
    RemoveProviderAccountProfile: {
      provider,
      account_profile: accountProfile,
    },
  }) as { ProviderAccountProfileRemoved?: { profile?: unknown } } | null
  const profile = response?.ProviderAccountProfileRemoved?.profile
  if (!isPlainRecord(profile)) {
    throw new CommandFailure("kernel_error", "kernel returned an unexpected account remove response")
  }
  return { profile }
}

export async function runAccountsUseOnRequest(
  { flags, positionals }: ReturnType<typeof parseArguments>,
  send: SendRequest,
  options: { readonly generateOperationId?: () => string } = {},
) {
  const provider = nonEmpty(positionals[0], "PROVIDER")
  const accountProfile = nonEmpty(positionals[1], "ACCOUNT_PROFILE")
  const to = nonEmpty(flags.get("--to") as string | undefined, "--to")
  const replace = flags.has("--replace")
  const operationId = flags.has("--operation-id")
    ? nonEmpty(flags.get("--operation-id") as string | undefined, "--operation-id")
    : (options.generateOperationId ?? randomUUID)()
  const listed = (await send({ ListGatewayKernels: {} }) as {
    GatewayKernelsListed?: { kernels?: Array<GatewayKernelEntry & { key_thumbprint?: string; public_key_thumbprint?: string }> }
  } | null)?.GatewayKernelsListed?.kernels ?? []
  const targetKernelId = matchGatewayKernelId(listed, to)
  if (!targetKernelId) {
    throw new CommandFailure("not_found", `no connected machine matched --to "${to}"`)
  }
  const targetEntry = listed.find(kernel => kernel.kernel_id === targetKernelId)
  // ListGatewayKernels does not return a key thumbprint; when omitted, the kernel resolves
  // the enrolled same-owner peer's verified public key thumbprint from owner authority.
  const thumbprint = targetEntry?.key_thumbprint ?? targetEntry?.public_key_thumbprint ?? ""
  const response = await send({
    CopyProviderAccountToKernel: {
      provider,
      account_profile: accountProfile,
      operation_id: operationId,
      target_kernel_id: targetKernelId,
      target_key_thumbprint: thumbprint,
      replace,
    },
  })
  if (isPlainRecord(response) && Object.hasOwn(response, "ProviderAccountCopyWaiting")) {
    return {
      status: "waiting_for_unlock" as const,
      wait: readOwnProperty(response.ProviderAccountCopyWaiting, "wait"),
      operation_id: operationId,
    }
  }
  if (isPlainRecord(response) && Object.hasOwn(response, "ProviderAccountCopied")) {
    return {
      status: "ready" as const,
      receipt: readOwnProperty(response.ProviderAccountCopied, "receipt"),
      operation_id: operationId,
    }
  }
  throw new CommandFailure("kernel_error", "kernel returned an unexpected use-on response")
}

export async function runAccountsOffersRequest(send: SendRequest) {
  const response = await send({ ListProviderAccountCopyOffers: {} })
  const offers = readOffers(response)
  const unavailable_peers = readUnavailablePeers(response)
  return unavailable_peers.length > 0 ? { offers, unavailable_peers } : { offers }
}

export async function runAccountsCopyRequest(
  { flags, positionals }: ReturnType<typeof parseArguments>,
  send: SendRequest,
  options: AccountsCopyOptions = {},
) {
  const provider = nonEmpty(positionals[0], "PROVIDER")
  const normalizedProvider = provider.toLowerCase()
  const accountProfile = nonEmpty(positionals[1], "ACCOUNT_PROFILE")
  const from = nonEmpty(flags.get("--from") as string | undefined, "--from")
  const replace = flags.has("--replace")
  const hasOperationId = flags.has("--operation-id")
  const generateOperationId = options.generateOperationId ?? randomUUID
  const operationId = hasOperationId
    ? nonEmpty(flags.get("--operation-id") as string | undefined, "--operation-id")
    : generateOperationId()

  const offersResponse = await send({ ListProviderAccountCopyOffers: {} })
  const offers = readOffers(offersResponse)
  const unavailablePeers = readUnavailablePeers(offersResponse)
  let offer: ProviderAccountCopyOffer
  try {
    offer = resolveCopyOffer(offers, provider, accountProfile, from)
  } catch (error) {
    if (!(error instanceof CommandFailure) || error.code !== "not_found") {
      throw error
    }
    // ListProviderAccountCopyOffers omits copies already installed on the target kernel.
    // For --replace or --operation-id replays, resolve source kernel metadata from remaining
    // offers or the source kernel's own self-offers so CopyProviderAccountFromKernel can run.
    const fromMatches = replace || hasOperationId ? matchOffersFrom(offers, from) : []
    if (fromMatches.length > 0) {
      const sample = fromMatches[0]!
      offer = {
        ...sample,
        provider: normalizedProvider,
        account_profile: accountProfile,
        label: accountProfile,
      }
    } else {
      const unavailablePeer = matchUnavailablePeerFrom(unavailablePeers, from)
      if (unavailablePeer) {
        throw new CommandFailure(unavailablePeer.code, unavailablePeer.message)
      }
      const relayStatus = await send({ RelayStatus: null })
      if (waitsForRelayConnection(relayStatus)) {
        throw new CommandFailure(
          "provider_account_copy_unavailable",
          `This machine is not connected yet, so it cannot reach "${from}". Wait until it is connected, then retry.`,
        )
      }
      if ((replace || hasOperationId) && options.resolveSourceSelfOffer) {
        const targetKernelId = readDaemonId(relayStatus)
        const selfOffer = await options.resolveSourceSelfOffer(from, normalizedProvider, accountProfile)
        if (!targetKernelId || !selfOffer || selfOffer.source_kernel_id === targetKernelId) {
          throw error
        }
        offer = { ...selfOffer, target_kernel_id: targetKernelId }
      } else {
        throw error
      }
    }
  }

  const response = await send({
    CopyProviderAccountFromKernel: {
      provider: offer.provider,
      account_profile: offer.account_profile,
      source_kernel_id: offer.source_kernel_id,
      source_key_thumbprint: offer.source_key_thumbprint,
      operation_id: operationId,
      replace,
    },
  })

  if (isPlainRecord(response) && Object.hasOwn(response, "ProviderAccountCopyWaiting")) {
    const wait = validateCopyWait(offer, operationId, readOwnProperty(response.ProviderAccountCopyWaiting, "wait"))
    return {
      status: "waiting_for_unlock" as const,
      wait,
      source_kernel_id: offer.source_kernel_id,
      source_label: offer.source_label,
      target_kernel_id: offer.target_kernel_id,
      provider: offer.provider,
      account_profile: offer.account_profile,
      operation_id: operationId,
      message: `Waiting for the owner to unlock the Vault on ${wait.target_label} before the copy expires.`,
      next_step: `Unlock the Vault on ${wait.target_label}, then run chariox accounts list to verify the copied account.`,
    }
  }

  if (isPlainRecord(response) && Object.hasOwn(response, "ProviderAccountCopied")) {
    const receipt = validateCopyReceipt(offer, operationId, readOwnProperty(response.ProviderAccountCopied, "receipt"))
    return {
      status: "copied" as const,
      receipt,
      source_kernel_id: offer.source_kernel_id,
      source_label: offer.source_label,
      target_kernel_id: offer.target_kernel_id,
      provider: offer.provider,
      account_profile: receipt.account_profile,
      source_profile_id: offer.account_profile,
      operation_id: operationId,
    }
  }

  throw new CommandFailure("kernel_error", "kernel returned an unexpected account copy response")
}

export async function runAccountsCommand(argv: readonly string[]): Promise<boolean> {
  if (argv[0] !== "accounts") return false
  const sub = argv[1]
  const rest = argv.slice(2)
  if (!sub || wantsHelp([sub])) {
    console.log(USAGE)
    return true
  }
  if (!["list", "rename", "mode", "set-default", "remove", "use-on", "offers", "copy"].includes(sub)) {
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
    } else if (sub === "rename") {
      targetKernel = flags.get("--kernel") as string | undefined
      const timeoutSeconds = timeoutOf(flags, LIST_TIMEOUT_SECONDS)
      const result = await withAgentKernel({ socket, kernel: targetKernel, timeoutSeconds }, send => runAccountsRenameRequest(parsed, send))
      console.log(JSON.stringify(result, null, 2))
    } else if (sub === "mode") {
      targetKernel = flags.get("--kernel") as string | undefined
      const timeoutSeconds = timeoutOf(flags, LIST_TIMEOUT_SECONDS)
      const result = await withAgentKernel({ socket, kernel: targetKernel, timeoutSeconds }, send => runAccountsModeRequest(parsed, send))
      console.log(JSON.stringify(result, null, 2))
    } else if (sub === "set-default") {
      targetKernel = flags.get("--kernel") as string | undefined
      const timeoutSeconds = timeoutOf(flags, LIST_TIMEOUT_SECONDS)
      const result = await withAgentKernel({ socket, kernel: targetKernel, timeoutSeconds }, send => runAccountsSetDefaultRequest(parsed, send))
      console.log(JSON.stringify(result, null, 2))
    } else if (sub === "remove") {
      targetKernel = flags.get("--kernel") as string | undefined
      const timeoutSeconds = timeoutOf(flags, LIST_TIMEOUT_SECONDS)
      const result = await withAgentKernel({ socket, kernel: targetKernel, timeoutSeconds }, send => runAccountsRemoveRequest(parsed, send))
      console.log(JSON.stringify(result, null, 2))
    } else if (sub === "use-on") {
      targetKernel = flags.get("--kernel") as string | undefined
      const timeoutSeconds = timeoutOf(flags, COPY_TIMEOUT_SECONDS)
      const result = await withAgentKernel({ socket, kernel: targetKernel, timeoutSeconds }, send => runAccountsUseOnRequest(parsed, send))
      console.log(JSON.stringify(result, null, 2))
      if (result.status === "waiting_for_unlock") process.exitCode = 6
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
      const result = await withAgentKernel(
        { socket, kernel: targetKernel, timeoutSeconds },
        send => runAccountsCopyRequest(parsed, send, {
          resolveSourceSelfOffer: makeSourceSelfOfferResolver(socket, timeoutSeconds),
        }),
      )
      console.log(JSON.stringify(result, null, 2))
      if (result.status === "waiting_for_unlock") process.exitCode = 6
    }
  } catch (error) {
    reportFailure(error, targetKernel ?? null)
  }
  return true
}

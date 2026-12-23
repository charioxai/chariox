import { LocalIpcError } from "./ipc.js"

export const DEFAULT_CONNECTED_STATUS = ""
export const MAX_TRANSIENT_POLL_FAILURES = 5
export const SILENT_POLL_THRESHOLD = 8
export const STATUS_BADGE_WIDTH = Math.max("DISCONNECTED".length, "SCREENSHOTTING".length)
const POLL_RETRY_BASE_MS = 250
const POLL_RETRY_MAX_MS = 2_000

export type PollRecoveryDecision = {
  retry: boolean
  delayMs: number
  message: string
}

export type ExitCleanupDecision = {
  exit: boolean
  exitCode: number
  message: string
}

export function shouldEndSessionOnCliExit(_createdSession: boolean, _connectedClientCount: number): boolean {
  return false
}

// The kernel and client name each transport step a failure passed through; the person reads only the reason.
const transportStep = /(?:kernel|local) transport `[^`]*` failed: /g

const PROVIDER_DISPLAY_NAMES: Readonly<Record<string, string>> = {
  claude: "Claude",
  codex: "Codex",
  opencode: "OpenCode",
  antigravity: "Antigravity",
}

function formatProviderDisplayName(raw: string): string {
  const key = raw.toLowerCase()
  if (!key) return "This provider"
  return Object.hasOwn(PROVIDER_DISPLAY_NAMES, key)
    ? PROVIDER_DISPLAY_NAMES[key]!
    : (raw[0]!.toUpperCase() + raw.slice(1).toLowerCase())
}

// An unauthenticated provider refusal carries account/transport detail for the log; the person reads one plain state and the Sign in action.
function plainUnauthenticatedRefusal(unwrapped: string, code: string | null): string | null {
  const body = unwrapped.replace(/\s*\(code=[^)]*\)\s*$/i, "").trim()
  // The kernel may name the requester first: "agent `x` needs codex account `y`: not authenticated".
  const accountMatch = /^(?:.*?\bneeds\s+)?(?:selected\s+)?(\w+) account\b(?:`[^`]*`|[^:`])*:\s*(?:is\s+)?not authenticated\b/i.exec(body)
    ?? /^selected\s+(\w+) account\b.*\bnot authenticated\b/i.exec(body)
  if (accountMatch) {
    return `${formatProviderDisplayName(accountMatch[1]!)} is signed out. Choose Sign in in Provider Accounts, then try again.`
  }
  if (code === "provider_profile_unauthenticated" || /\bcode=provider_profile_unauthenticated\b/i.test(unwrapped) || /^provider profile is not authenticated\b/i.test(body)) {
    const named = /^\s*(\w+) account\b/i.exec(body)?.[1]
    const subject = named ? formatProviderDisplayName(named) : "This provider"
    return `${subject} is signed out. Choose Sign in in Provider Accounts, then try again.`
  }
  return null
}

export function describeCliError(error: unknown): string {
  if (error instanceof LocalIpcError || error instanceof Error) {
    const unwrapped = error.message.replace(transportStep, "")
    const code = error instanceof LocalIpcError ? error.code : null
    return plainUnauthenticatedRefusal(unwrapped, code) ?? unwrapped
  }
  return String(error)
}

export function getPollRecoveryDecision(
  operation: string,
  error: unknown,
  consecutiveFailures: number,
): PollRecoveryDecision {
  if (!(error instanceof LocalIpcError)) {
    return {
      retry: false,
      delayMs: 0,
      message: describeCliError(error),
    }
  }

  const failures = Number.isFinite(consecutiveFailures)
    ? Math.max(1, Math.floor(consecutiveFailures))
    : MAX_TRANSIENT_POLL_FAILURES

  if (failures >= MAX_TRANSIENT_POLL_FAILURES) {
    return {
      retry: false,
      delayMs: 0,
      message: `Lost connection while ${operation}: ${describeCliError(error)}`,
    }
  }

  return {
    retry: true,
    delayMs: Math.min(POLL_RETRY_BASE_MS * 2 ** (failures - 1), POLL_RETRY_MAX_MS),
    message: `Lost connection while ${operation}; retrying (${failures}/${MAX_TRANSIENT_POLL_FAILURES - 1}).`,
  }
}

export function getExitCleanupDecision(
  error: unknown,
  previousCleanupFailure: boolean,
): ExitCleanupDecision {
  const message = describeCliError(error)

  if (previousCleanupFailure) {
    return {
      exit: true,
      exitCode: 1,
      message: `Exit cleanup failed again: ${message}. Forcing exit.`,
    }
  }

  return {
    exit: false,
    exitCode: 1,
    message: `Exit cleanup failed: ${message}. Run /exit or press Ctrl+C again to force quit.`,
  }
}

import { LocalIpcError } from "@chariox/kernel-client/ipc"
import { CommandFailure } from "./agent-command-table.js"
import { describeCliError } from "./runtime.js"

const LOCAL_CONNECTION_LOSS = ["connection_closed", "outcome_unknown", "write_failed"]
const CONNECT_OPERATION = "connect kernel websocket"

export function lostInFlight(error: unknown): boolean {
  return error instanceof LocalIpcError && error.operation !== CONNECT_OPERATION && error.code !== null && LOCAL_CONNECTION_LOSS.includes(error.code)
}

// The kernel cannot read the identity of a process inside an agent's sandbox over the Unix grant socket.
// When the agent credential is missing, direct the caller to a shell with CHARIOX_AGENT_CLI_TOKEN or an access request.
const AGENT_SHELL_UNCONFIRMED = "This command runs in an agent's shell without that agent's credential, so the kernel cannot tell who is asking, and trying again will not change that. Run it from the agent's own shell (the one that has CHARIOX_AGENT_CLI_TOKEN), or ask the owner to grant access with `chariox access request`."

// When CHARIOX_AGENT_CLI_TOKEN is already present, the command still took the local Unix grant socket (for example
// `chariox access status|request|cover` or an explicit `--socket`/`--kernel` grant path), which verifies OS process
// ancestry rather than the bearer token. Name the grant path instead of blaming a missing token.
const AGENT_SHELL_GRANT_SOCKET_UNCONFIRMED = "This command uses the local Unix grant socket (not CHARIOX_AGENT_CLI_TOKEN), where the kernel verifies OS process ancestry and could not confirm this confined agent shell's host ancestry. Ordinary local agent commands in this shell already use CHARIOX_AGENT_CLI_TOKEN without a grant; for grant operations (`chariox access status|request|cover`), run them from an ordinary host shell outside this sandbox or pass --holder-pid with a visible host ancestor PID."

/** The kernel named its endpoint for this process, or confined it: it runs in an agent's shell. */
function inAgentShell(): boolean {
  return Boolean(process.env.CHARIOX_KERNEL_URL?.trim() || process.env.CHARIOX_KERNEL_STATE_CONFINED?.trim())
}

function hasAgentTokenInEnv(): boolean {
  return Boolean(process.env.CHARIOX_AGENT_CLI_TOKEN?.trim())
}

// A job reaches its kernel only with the credential the kernel put in its environment: that of the agent run that
// started it, or of the job itself when another kernel placed it. Without one, nothing else gets in from inside the
// job, so "start the kernel" or "request access" would send the agent the wrong way.
const JOB_WITHOUT_CREDENTIAL = "This job has no kernel credential, or its credential ended: a job gets the credential of the agent run that started it (a job placed from another kernel gets one of its own), and it stops working when that run or job ends. Start the job again from a running agent, or run this command in the agent's own shell."

/** The kernel started this process as a job, and the job has no credential it accepts. */
function jobWithoutCredential(code: string | null): boolean {
  if (!process.env.CHARIOX_KERNEL_JOB?.trim()) return false
  return !process.env.CHARIOX_KERNEL_URL?.trim() || code === "authentication_failed"
}

export function failureOf(error: unknown): CommandFailure {
  if (error instanceof CommandFailure) {
    return error.code === "kernel_unreachable" && jobWithoutCredential(null) ? new CommandFailure(error.code, JOB_WITHOUT_CREDENTIAL) : error
  }
  if (error instanceof LocalIpcError) {
    const message = describeCliError(error)
    if ((error.operation === CONNECT_OPERATION || error.code === "kernel_access_unconfirmed") && jobWithoutCredential(error.code)) {
      return new CommandFailure(error.operation === CONNECT_OPERATION ? "kernel_unreachable" : "kernel_access_unconfirmed", JOB_WITHOUT_CREDENTIAL)
    }
    if (error.operation === CONNECT_OPERATION) return new CommandFailure("kernel_unreachable", `${message}; start the kernel or pass --socket PATH`)
    if (lostInFlight(error)) return new CommandFailure("kernel_connection_lost", message)
    if (error.code === "kernel_access_unconfirmed" && inAgentShell()) {
      return new CommandFailure(error.code, hasAgentTokenInEnv() ? AGENT_SHELL_GRANT_SOCKET_UNCONFIRMED : AGENT_SHELL_UNCONFIRMED)
    }
    return new CommandFailure(error.code ?? "cli_error", message)
  }
  return new CommandFailure("cli_error", error instanceof Error ? error.message : String(error))
}

export function lostConnectionFailure(probeError: unknown): CommandFailure {
  if (probeError instanceof LocalIpcError && probeError.code === "kernel_access_ended") {
    return new CommandFailure("kernel_access_ended", "Access ended while the request was in flight. Check whether it ran, then run `chariox access request --no-wait` before retrying.")
  }
  if (probeError instanceof LocalIpcError && probeError.code === "kernel_access_not_covered") {
    return new CommandFailure("kernel_access_not_covered", "This process has no kernel access after the connection dropped. Check whether it ran, then run `chariox access reattach` (if durably approved) or `chariox access request --until-exit --no-wait` before retrying.")
  }
  return new CommandFailure("kernel_connection_lost", "the connection to the local kernel was lost before the answer; the request may or may not have run")
}


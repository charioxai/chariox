// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { LocalIpcError, type LocalIpcClient as KernelClient } from "@chariox/kernel-client/ipc"
import type { KernelTarget } from "@chariox/kernel-client/kernel-transport-requests"
import { CommandFailure, ONE_OFF_COMMAND_HINT, exitCodeFor, familyUsageOf, guideText, helpOf, parseArguments, usageOf, wantsHelp } from "./agent-command-table.js"
import { defaultKernelEndpoint } from "./cli-options.js"
import { LocalIpcClient } from "./ipc.js"
import { kernelUnixClient } from "./kernel-unix-client.js"
import { FILES_VERBS, runFilesVerb, type SendRequest } from "./kernel-files.js"
import { FILE_CHUNK_BYTES } from "./kernel-file-window.js"
import { runTerminalVerb, TERMINAL_ATTACH_USAGE, TERMINAL_VERBS, waitMsOf, type TerminalFlags, type TerminalVerb } from "./terminal-verbs.js"

import { runExec } from "./exec-command.js"
import { EXEC_REQUEST_MARGIN_SECONDS, LATE_STDIN_NOTICE, lateStdin, ownStdin, readExecInput, runKernelExec, stdinIsRegularFile } from "./kernel-exec.js"
import { runExecPlace } from "./exec-place-command.js"
import { JOBS_VERBS, runJobsVerb, type JobsOptions } from "./jobs-command.js"

import { EVENT_VERBS, eventTimeoutSeconds, runEventsVerb } from "./events-command.js"
import { runEventsMcp, type KernelRoutes } from "./events-mcp.js"

import { failureOf, lostInFlight, lostConnectionFailure } from "./kernel-command-failure.js"
export { failureOf, lostConnectionFailure } from "./kernel-command-failure.js"

const DEFAULT_TIMEOUT_SECONDS = 30
const FILE_HASH_TIMEOUT_SECONDS = 300
const PROBE_TIMEOUT_SECONDS = 5
const CONNECT_OPERATION = "connect kernel websocket"

export function reportFailure(error: unknown, kernel: string | null = null): void {
  const failure = failureOf(error)
  process.stderr.write(`${JSON.stringify({ error: { code: failure.code, message: failure.message, kernel, ...failure.details } })}\n`)
  process.exitCode = exitCodeFor(failure.code)
}

export async function probeKernel(socket: string | undefined, timeoutSeconds = PROBE_TIMEOUT_SECONDS): Promise<unknown> {
  const client = kernelClientFor(socket)
  try { return await sendWithin(client.send({ ListGatewayKernels: {} }), timeoutSeconds) } finally { await client.close() }
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function ownRecord(value: unknown, key: string): Record<string, unknown> | undefined {
  if (!isPlainRecord(value) || !Object.hasOwn(value, key)) return undefined
  const child = value[key]
  return isPlainRecord(child) ? child : undefined
}

function expectOwnProperty(value: unknown, key: string): unknown {
  if (!isPlainRecord(value) || !Object.hasOwn(value, key)) {
    throw new CommandFailure("kernel_error", `the kernel returned an unexpected ${key} response`)
  }
  return value[key]
}

/** Repeated `--kernel`: none is this kernel, one is that kernel (or "all"), several are a list. */
export function kernelTargetOf(named: readonly string[]): KernelTarget | undefined {
  if (named.length === 0) return undefined
  if (named.some(name => !name.trim())) throw new CommandFailure("usage", "--kernel must not be empty")
  if (named.length === 1) return named[0]
  if (named.includes("all")) throw new CommandFailure("usage", "--kernel all is every kernel; do not repeat it with other kernels")
  return [...new Set(named)]
}

const RETIRED_SKILL_REQUEST_REPLACEMENTS: Readonly<Record<string, string>> = {
  ListSkills: "chariox skills list or {\"SkillsV2\":{\"action\":\"catalog\",\"project_id\":null,\"agent_id\":null}}",
  GetSkill: "{\"SkillsV2\":{\"action\":\"get\",\"skill_id\":\"...\",\"project_id\":null}}",
  UpsertSkill: "SkillsV2 preview/mutate requests (run chariox guide)",
  InstallSkill: "SkillsV2 preview/mutate requests (run chariox guide)",
  UpdateSkill: "SkillsV2 preview/mutate requests (run chariox guide)",
  UninstallSkill: "SkillsV2 preview/mutate requests (run chariox guide)",
  ImportSkills: "SkillsV2 preview/mutate requests (run chariox guide)",
}

export function parseRequestBody(text: string): Record<string, unknown> {
  let body: unknown
  try { body = JSON.parse(text) } catch { throw new CommandFailure("usage", "chariox request reads one JSON request object on stdin") }
  if (!body || typeof body !== "object" || Array.isArray(body) || "__kernel_transport" in body) {
    throw new CommandFailure("usage", "chariox request reads one JSON request object on stdin; subscriptions are not supported")
  }
  const record = body as Record<string, unknown>
  const keys = Object.keys(record)
  if (keys.length === 1) {
    const replacement = RETIRED_SKILL_REQUEST_REPLACEMENTS[keys[0]!]
    if (replacement) throw new CommandFailure("usage", `${keys[0]} was retired; use ${replacement}`)
  }
  return record
}

function parseTimeout(value: string | true | undefined): number {
  if (value === undefined) return DEFAULT_TIMEOUT_SECONDS
  if (typeof value !== "string" || !/^(?:\d+\.?\d*|\.\d+)$/.test(value)) {
    throw new CommandFailure("usage", "--timeout needs a positive number of seconds")
  }
  const seconds = Number(value)
  if (!Number.isFinite(seconds) || seconds <= 0) throw new CommandFailure("usage", "--timeout needs a positive number of seconds")
  return seconds
}

async function sendWithin<T>(send: Promise<T>, seconds: number): Promise<T> {
  let timer: NodeJS.Timeout | undefined
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new CommandFailure("kernel_request_timeout", `no answer within ${seconds} seconds; the request may or may not have run. For a state-changing request retry once with the same --command-id`)), seconds * 1000)
  })
  try { return await Promise.race([send, timeout]) } finally { clearTimeout(timer) }
}

// An older kernel ignores `kernel` and would run the request on this computer.
async function requireKernelGateway(socket: string | undefined, timeoutSeconds: number): Promise<void> {
  const unsupported = new CommandFailure("kernel_not_available", "This computer's Chariox kernel cannot forward to other kernels; update it.")
  const client = kernelClientFor(socket)
  try {
    const response = await sendWithin(client.send<unknown>({ RelayStatus: null }), timeoutSeconds)
    const relayStatus = ownRecord(response, "RelayStatus")
    const status = ownRecord(relayStatus, "status")
    const capabilities = status && Object.hasOwn(status, "capabilities") ? status.capabilities : undefined
    if (!Array.isArray(capabilities) || !capabilities.includes("kernel_gateway_v1")) throw unsupported
  } catch (error) {
    if (lostInFlight(error)) {
      throw lostConnectionFailure(
        await probeKernel(socket, Math.min(timeoutSeconds, PROBE_TIMEOUT_SECONDS))
          .then(() => null, probeError => probeError),
      )
    }
    // A grant refusal is the answer itself; only an older kernel's failure means "update it".
    const refusal = error instanceof LocalIpcError && error.code?.startsWith("kernel_access_")
    throw error instanceof LocalIpcError && error.operation !== CONNECT_OPERATION && !refusal ? unsupported : error
  } finally { await client.close() }
}

// An agent's own shell: the kernel gave its run a credential for the kernel's own endpoint
// (CHARIOX_AGENT_CLI_TOKEN + CHARIOX_KERNEL_URL). It comes first — for this kernel and for
// `--kernel <remote>` (row 994) — so the agent needs no access grant and has the same reach as
// MCP `chariox_kernel_request`; the kernel's own reach and gateway gates answer for what an agent
// may not do. An explicit `--socket` still selects that grant socket.
export function kernelClientFor(
  socket: string | undefined,
  route: {
    kernel?: KernelTarget | undefined
    commandId?: string | undefined
    controlResponseStallMs?: number | undefined
    onSubscriptionEnded?: (error: unknown) => void
  } = {},
): KernelClient {
  if (socket === undefined && agentCredentialInEnvironment()) {
    return new LocalIpcClient(defaultKernelEndpoint(), {
      ...localAgentClientOptions(route.commandId, route.controlResponseStallMs),
      kernel: route.kernel,
      onSubscriptionEnded: route.onSubscriptionEnded,
    })
  }
  return kernelUnixClient(socket, route)
}

export function filesRequestTimeoutSeconds(body: Record<string, unknown>, explicitTimeoutSeconds: number | undefined): number {
  if (explicitTimeoutSeconds !== undefined) return explicitTimeoutSeconds
  const stat = body.StatKernelFile as { with_sha256?: unknown } | undefined
  if (stat && stat.with_sha256 === true) return FILE_HASH_TIMEOUT_SECONDS
  const write = body.WriteKernelFile as { offset?: unknown; total_size?: unknown } | undefined
  if (write && typeof write.offset === "number" && typeof write.total_size === "number" && write.offset + FILE_CHUNK_BYTES >= write.total_size) {
    return FILE_HASH_TIMEOUT_SECONDS
  }
  return DEFAULT_TIMEOUT_SECONDS
}

// Every request of `use` shares one connection and its own timeout; a transfer is many requests.
export async function withKernel<T>(
  options: {
    socket: string | undefined
    kernel?: KernelTarget | undefined
    commandId?: string | undefined
    timeoutSeconds: number
    requestTimeoutSeconds?: (body: Record<string, unknown>) => number
    maxTimeoutSeconds?: number
  },
  use: (send: SendRequest) => Promise<T>,
): Promise<T> {
  const timeoutFor = (body: Record<string, unknown>) => options.requestTimeoutSeconds?.(body) ?? options.timeoutSeconds
  const stallMs = Math.max(30_000, Math.ceil((options.maxTimeoutSeconds ?? options.timeoutSeconds) * 1000))
  if (options.kernel !== undefined) await requireKernelGateway(options.socket, options.timeoutSeconds)
  const client = kernelClientFor(options.socket, { kernel: options.kernel, commandId: options.commandId, controlResponseStallMs: stallMs })
  try {
    return await use(body => sendWithin(client.send<unknown>(body), timeoutFor(body)).catch(async error => {
      // Normalize transport loss before a streaming command attaches its resume
      // cursors; an outer catch would lose those details or the IPC error type.
      if (!lostInFlight(error)) throw error
      throw lostConnectionFailure(
        await probeKernel(options.socket, Math.min(options.timeoutSeconds, PROBE_TIMEOUT_SECONDS))
          .then(() => null, probeError => probeError),
      )
    }))
  } finally { await client.close() }
}

// The kernel client removes the credential from the environment when it first uses it, so a process that has
// seen it once keeps taking the agent route for its later requests.
let agentProcess = false

/** The kernel put its credential for this run in the environment: the run's shell is an agent's. */
function agentCredentialInEnvironment(): boolean {
  if (!agentProcess && process.env.CHARIOX_AGENT_CLI_TOKEN?.trim() && process.env.CHARIOX_KERNEL_URL?.trim()) agentProcess = true
  return agentProcess
}

export function localAgentClientOptions(commandId: string | undefined, controlResponseStallMs = 30000) {
  return { controlRequestRetryDeadlineMs: 0, controlResponseStallMs, commandId }
}

/** The unix grant socket in the environment, unless an explicit kernel URL selects the owner endpoint. */
export function envDaemonSocket(): string | undefined {
  if (process.env.CHARIOX_KERNEL_URL?.trim()) return undefined
  const socket = process.env.CHARIOX_DAEMON_SOCKET
  return socket?.trim() ? socket : undefined
}

/** An owner uses the ordinary local endpoint. An external agent can name its grant socket via --socket or CHARIOX_DAEMON_SOCKET. */
export async function withAgentKernel<T>(
  options: { socket: string | undefined; kernel?: string | undefined; commandId?: string | undefined; timeoutSeconds?: number | undefined },
  use: (send: SendRequest) => Promise<T>,
): Promise<T> {
  const { timeoutSeconds } = options
  const socket = options.socket ?? envDaemonSocket()
  if (socket || options.kernel) return withKernel({ ...options, socket, timeoutSeconds: timeoutSeconds ?? DEFAULT_TIMEOUT_SECONDS }, use)
  // The owner's command id travels with the request, so a retry replays the first result.
  const client = new LocalIpcClient(defaultKernelEndpoint(), localAgentClientOptions(options.commandId))
  // On the owner's own endpoint only a command that names a limit has one; the others keep the client's.
  const send: SendRequest = timeoutSeconds === undefined ? body => client.send(body) : body => sendWithin(client.send(body), timeoutSeconds)
  try { return await use(send) } finally { await client.close() }
}

export function sendRequest(
  body: Record<string, unknown>,
  options: { socket: string | undefined; kernel?: KernelTarget | undefined; commandId?: string | undefined; timeoutSeconds: number },
): Promise<unknown> {
  if ("AttachToSession" in body && !options.commandId?.trim()) {
    return Promise.reject(new CommandFailure("command_id_required", "AttachToSession changes Room state; supply --command-id ID and reuse it only to retry this attachment. Use the returned SessionAttached.attachment.id."))
  }
  return withKernel(options, send => send(body))
}

// The inbox lives on this computer's kernel; a decision raised by another kernel is answered through the gateway.
export function eventsMcpRoutes(send: SendRequest, socket: string | undefined, timeoutSeconds: number): KernelRoutes {
  return {
    isLocal: async kernel => {
      const response = await send({ RelayStatus: null })
      const status = ownRecord(ownRecord(response, "RelayStatus"), "status")
      const daemonId = status && Object.hasOwn(status, "daemon_id") && typeof status.daemon_id === "string" ? status.daemon_id : ""
      if (!daemonId) throw new CommandFailure("kernel_not_available", "This computer's Chariox kernel did not report its id; update it.")
      return daemonId === kernel
    },
    sendTo: (kernel, request) => sendRequest(request, { socket, kernel, timeoutSeconds }),
  }
}

// Ends only by failing: the stream has no end of its own, and a lost connection says where to resume.
export async function watchKernel(
  options: { socket: string | undefined; kernel: string; sessionId: string; attachmentId: string; from: number | null },
  print: (line: string) => void,
): Promise<never> {
  await requireKernelGateway(options.socket, DEFAULT_TIMEOUT_SECONDS)
  let lastEventId = options.from
  let lose!: (failure: unknown) => void
  const lost = new Promise<never>((_, reject) => { lose = reject })
  const client = kernelClientFor(options.socket, { kernel: options.kernel, onSubscriptionEnded: lose })
  client.onKernelEvent((event, frame) => {
    if (frame) {
      lastEventId = frame.event_id
      print(JSON.stringify(frame))
    } else if (event.event === "transport_closed") {
      // The client would reconnect on its own; a watcher that missed events must say so instead.
      // A revoked or expired grant closes the socket too: a fresh connection tells which.
      void probeKernel(options.socket).then(() => null, probeError => probeError).then(probeError => {
        if (probeError instanceof LocalIpcError && probeError.code === "kernel_access_ended") {
          lose(new CommandFailure("kernel_access_ended", "the access grant ended; this watch stopped"))
        } else if (probeError instanceof LocalIpcError && probeError.code === "kernel_access_not_covered") {
          lose(new CommandFailure("kernel_access_not_covered", "this process no longer has kernel access; this watch stopped"))
        } else {
          lose(new CommandFailure("kernel_connection_lost", `the connection to the local kernel was lost; events may have been missed. Run chariox watch again${lastEventId === null ? "" : ` with --from ${lastEventId}`}.`))
        }
      })
    }
  })
  try {
    await Promise.race([client.subscribeToKernelEvents(options.sessionId, options.attachmentId, { resumeFromEventId: options.from }), lost])
    return await lost
  } finally { await client.close() }
}

function parseEventId(value: string | true | undefined): number | null {
  if (value === undefined) return null
  if (typeof value !== "string" || !/^\d+$/.test(value)) {
    throw new CommandFailure("usage", "--from needs an event id: a whole number from 0")
  }
  const id = Number(value)
  if (!Number.isSafeInteger(id) || id < 0) throw new CommandFailure("usage", "--from needs an event id: a whole number from 0")
  return id
}

async function readStdin(): Promise<string> {
  const chunks: Buffer[] = []
  for await (const chunk of process.stdin) chunks.push(chunk as Buffer)
  return Buffer.concat(chunks).toString("utf8")
}

export async function runKernelsCommand(argv: string[]): Promise<boolean> {
  const [command, ...rest] = argv
  if (command === undefined) return false
  // `chariox terminal --session ...` is the interactive attach for a person; a verb first is the agent's.
  const terminalVerb = command === "terminal" ? TERMINAL_VERBS.find(name => name === rest[0]) : undefined
  // A bare `chariox terminal` is the attach to the kernel's own terminal (terminal-command.ts); only --help prints the usage.
  const terminalFamily = command === "terminal" && rest[0] === "--help"
  if (command !== "whats-new" && command !== "guide" && command !== "kernels" && command !== "request" && command !== "watch" && command !== "files" && command !== "events" && command !== "exec" && command !== "jobs" && !terminalVerb && !terminalFamily) return false
  if (terminalFamily) {
    console.log(`${TERMINAL_ATTACH_USAGE}\n${familyUsageOf("terminal", TERMINAL_VERBS)}`)
    return true
  }
  // `chariox exec place` has its own flags: --kernel names where the held command runs.
  const execPlace = command === "exec" && rest[0] === "place"
  const KERNELS_VERBS = ["list", "unlink", "undo-unlink", "restart"] as const
  const kernelsVerb = command === "kernels" ? KERNELS_VERBS.find(name => name === rest[0]) : undefined
  if (wantsHelp(rest)) {
    const family = command === "events" ? EVENT_VERBS : command === "files" ? FILES_VERBS : command === "jobs" ? JOBS_VERBS : undefined
    const verb = family?.find(name => name === rest[0])
    console.log(family && !verb ? familyUsageOf(command, family) : helpOf(kernelsVerb ? `kernels ${kernelsVerb}` : family ? `${command} ${verb}` : terminalVerb ? `terminal ${terminalVerb}` : execPlace ? "exec place" : command))
    return true
  }
  let kernel: string | null = null
  try {
    if (command === "events") {
      const verb = EVENT_VERBS.find(name => name === rest[0])
      if (!verb) throw new CommandFailure("usage", familyUsageOf("events", EVENT_VERBS))
      const { flags, positionals } = parseArguments(`events ${verb}`, rest.slice(1))
      const socket = flags.get("--socket") as string | undefined
      if (verb === "watch") for (const signal of ["SIGINT", "SIGTERM"] as const) process.once(signal, () => process.exit(0))
      if (verb === "mcp") {
        process.exitCode = await withKernel({ socket, timeoutSeconds: 90 }, send => runEventsMcp(send, process.stdin, process.stdout, eventsMcpRoutes(send, socket, 90)))
        return true
      }
      process.exitCode = await withKernel({ socket, timeoutSeconds: eventTimeoutSeconds(verb, flags) + DEFAULT_TIMEOUT_SECONDS }, send => runEventsVerb(verb, flags, positionals, send, value => console.log(JSON.stringify(value))))
      return true
    }
    if (command === "jobs") {
      const verb = JOBS_VERBS.find(name => name === rest[0])
      if (!verb) throw new CommandFailure("usage", familyUsageOf("jobs", JOBS_VERBS))
      // What follows `--` of `jobs run` is the program to run, not options.
      const split = verb === "run" ? rest.indexOf("--") : -1
      const program = split < 0 ? [] : rest.slice(split + 1)
      const { flags, positionals } = parseArguments(`jobs ${verb}`, (split < 0 ? rest : rest.slice(0, split)).slice(1))
      kernel = (flags.get("--kernel") as string | undefined) ?? null
      const options: JobsOptions | undefined = verb === "run"
        ? positionals.length === 0 && program.length > 0
          ? { verb, command: program, directory: flags.get("--directory") as string | undefined, timeoutSeconds: flags.has("--timeout") ? parseTimeout(flags.get("--timeout")) : undefined }
          : undefined
        : verb === "list" ? positionals.length === 0 ? { verb } : undefined
        : positionals.length === 1 ? { verb, jobId: positionals[0]! } : undefined
      if (!options) throw new CommandFailure("usage", `${usageOf(`jobs ${verb}`)}${verb === "run" ? " -- argv..." : ""}`)
      const answer = await withKernel({ socket: flags.get("--socket") as string | undefined, kernel: kernel ?? undefined, timeoutSeconds: DEFAULT_TIMEOUT_SECONDS }, send => runJobsVerb(options, send))
      console.log(JSON.stringify(answer))
      return true
    }
    // `files` is a command family: the verb is part of the table name.
    const verb = command === "files" ? FILES_VERBS.find(name => name === rest[0]) : undefined
    if (command === "files" && !verb) throw new CommandFailure("usage", familyUsageOf("files", FILES_VERBS))
    // What follows `--` of `terminal open` is the program to run, not options.
    const split = terminalVerb === "open" || (command === "exec" && !execPlace) ? rest.indexOf("--") : -1
    const program = split < 0 ? [] : rest.slice(split + 1)
    const options = split < 0 ? rest : rest.slice(0, split)
    // `chariox kernels [list [--all] | unlink <id> | undo-unlink <id> | restart]` manages kernels; a bare `kernels` still lists reachable ones.
    const { flags, repeated, positionals } = parseArguments(kernelsVerb ? `kernels ${kernelsVerb}` : verb ? `files ${verb}` : terminalVerb ? `terminal ${terminalVerb}` : execPlace ? "exec place" : command, verb || terminalVerb || execPlace || kernelsVerb ? options.slice(1) : options)
    const socket = flags.get("--socket") as string | undefined
    if (execPlace) {
      const session = flags.get("--session") as string | undefined
      const target = flags.get("--kernel") as string | undefined
      if (positionals.length !== 1 || session === undefined || target === undefined) throw new CommandFailure("usage", usageOf("exec place"))
      const placed = await withKernel({ socket, timeoutSeconds: DEFAULT_TIMEOUT_SECONDS }, send =>
        runExecPlace({ session, execId: positionals[0]!, kernel: target, directory: flags.get("--directory") as string | undefined }, send))
      console.log(JSON.stringify(placed))
    } else if (command === "exec") {
      const inRoom = flags.has("--session") || flags.has("--workspace")
      if (flags.has("--detach")) {
        if (positionals.length || program.length === 0 || inRoom || flags.has("--host-agent") || flags.has("--stdin") || flags.has("--stdin-file")) {
          throw new CommandFailure("usage", "Usage: chariox exec --detach [--kernel NAME] [--directory PATH] [--timeout SECONDS] -- argv...   (your job on the kernel: no Room, no stdin)")
        }
        kernel = (flags.get("--kernel") as string | undefined) ?? null
        const options: JobsOptions = { verb: "run", command: program, directory: flags.get("--directory") as string | undefined, timeoutSeconds: flags.has("--timeout") ? parseTimeout(flags.get("--timeout")) : undefined }
        const answer = await withKernel({ socket, kernel: kernel ?? undefined, timeoutSeconds: DEFAULT_TIMEOUT_SECONDS }, send => runJobsVerb(options, send))
        console.log(JSON.stringify(answer))
        const job = ownRecord(answer, "job")
        const id = job && Object.hasOwn(job, "job_id") && typeof job.job_id === "string" ? job.job_id : ""
        if (id) process.stderr.write(`chariox: started job ${id}; it runs on after this call. Read it with chariox jobs show ${id}${kernel ? ` --kernel ${kernel}` : ""}\n`)
        return true
      }
      if (positionals.length || program.length === 0 || (flags.has("--session") && flags.has("--workspace")) || (flags.has("--host-agent") && !flags.has("--session")) || (inRoom && flags.has("--directory"))) {
        throw new CommandFailure("usage", "Usage: chariox exec [--kernel NAME] [--directory PATH] -- argv...   (a command on the kernel, no Room)\n       chariox exec [--kernel NAME] (--session ROOM | --workspace PATH) [--host-agent AGENT] -- argv...")
      }
      kernel = (flags.get("--kernel") as string | undefined) ?? null
      if (!inRoom) {
        const timeoutSeconds = parseTimeout(flags.get("--timeout"))
        const stdinFile = flags.get("--stdin-file") as string | undefined
        const late = lateStdin()
        const stdin = stdinFile !== undefined
          ? { kind: "file" as const, path: stdinFile }
          : flags.has("--stdin")
            ? { kind: "stream" as const, stream: ownStdin() }
            : await readExecInput(ownStdin(), { regularFile: stdinIsRegularFile(), timeoutSeconds, late })
        try {
          process.exitCode = await withKernel({ socket, timeoutSeconds: timeoutSeconds + EXEC_REQUEST_MARGIN_SECONDS, kernel: kernel ?? undefined }, send =>
            runKernelExec({ command: program, directory: flags.get("--directory") as string | undefined, timeoutSeconds, stdin, signals: process }, send, process.stdout))
        } finally {
          late.stop()
          if (late.arrived) process.stderr.write(`${LATE_STDIN_NOTICE}\n`)
        }
        return true
      }
      if (flags.has("--stdin-file") || flags.has("--stdin")) throw new CommandFailure("usage", "--stdin and --stdin-file are for a command on the kernel itself; with --session or --workspace the command's stdin is yours")
      const timeoutSeconds = parseTimeout(flags.get("--timeout"))
      if (timeoutSeconds > 86_400) throw new CommandFailure("usage", "--timeout cannot exceed 86400 seconds")
      process.exitCode = await withKernel({ socket, timeoutSeconds: DEFAULT_TIMEOUT_SECONDS, kernel: kernel ?? undefined }, send =>
        runExec({ session: flags.get("--session") as string | undefined, workspace: flags.get("--workspace") as string | undefined,
          hostAgent: flags.get("--host-agent") as string | undefined, command: program, timeoutSeconds }, send,
          { stdin: process.stdin.isTTY ? undefined : process.stdin, stdout: process.stdout, stderr: process.stderr, signals: process }))
    } else if (command === "whats-new") {
      kernel = (flags.get("--kernel") as string | undefined) ?? null
      const response = await sendRequest({ GetAgentReleaseNotes: {} }, { socket, kernel: kernel ?? undefined, timeoutSeconds: DEFAULT_TIMEOUT_SECONDS })
      const notes = ownRecord(response, "AgentReleaseNotes")
      if (!notes || !Object.hasOwn(notes, "text") || typeof notes.text !== "string") {
        throw new CommandFailure("kernel_not_available", "Update this kernel to read its agent release notes.")
      }
      process.stdout.write(notes.text)
    } else if (command === "guide") {
      console.log(guideText())
    } else if (kernelsVerb === "restart") {
      kernel = (flags.get("--kernel") as string | undefined) ?? null
      if (flags.has("--browser")) {
        const response = await sendRequest({ KernelBrowser: { command: { op: "restart" } } }, { socket, kernel: kernel ?? undefined, timeoutSeconds: parseTimeout(flags.get("--timeout")) + 60 })
        const browser = ownRecord(response, "KernelBrowser")
        console.log(JSON.stringify(browser && Object.hasOwn(browser, "result") ? browser.result : response))
      } else {
        const response = await sendRequest({ RestartKernel: {} }, { socket, kernel: kernel ?? undefined, timeoutSeconds: parseTimeout(flags.get("--timeout")) })
        console.log(JSON.stringify(response))
      }
    } else if (kernelsVerb === "unlink") {
      if (positionals.length !== 1 || !positionals[0]?.trim()) throw new CommandFailure("usage", usageOf("kernels unlink"))
      const response = await sendRequest({ CloudAccountKernels: { action: "unlink", target_id: positionals[0]! } }, { socket, timeoutSeconds: parseTimeout(flags.get("--timeout")) })
      console.log(JSON.stringify(expectOwnProperty(response, "AccountKernelUnlinked")))
    } else if (kernelsVerb === "undo-unlink") {
      if (positionals.length !== 1 || !positionals[0]?.trim()) throw new CommandFailure("usage", usageOf("kernels undo-unlink"))
      const response = await sendRequest({ CloudAccountKernels: { action: "undo_unlink", target_id: positionals[0]! } }, { socket, timeoutSeconds: parseTimeout(flags.get("--timeout")) })
      console.log(JSON.stringify(expectOwnProperty(response, "AccountKernelRemovalUndone")))
    } else if (command === "kernels") {
      if (positionals.length > 0) throw new CommandFailure("usage", usageOf(kernelsVerb ? `kernels ${kernelsVerb}` : "kernels"))
      const timeoutSeconds = parseTimeout(flags.get("--timeout"))
      if (flags.has("--all")) {
        const listed = await sendRequest({ CloudAccountKernels: { action: "list" } }, { socket, timeoutSeconds })
        console.log(JSON.stringify(expectOwnProperty(listed, "AccountKernelsListed")))
      } else {
        const listed = await sendRequest({ ListGatewayKernels: {} }, { socket, timeoutSeconds })
        console.log(JSON.stringify(expectOwnProperty(listed, "GatewayKernelsListed")))
      }
    } else if (command === "watch") {
      // Stopping a watch is the normal way to end it, not a failure.
      for (const signal of ["SIGINT", "SIGTERM"] as const) process.once(signal, () => process.exit(0))
      kernel = (flags.get("--kernel") as string | undefined) ?? null
      const sessionId = flags.get("--session") as string | undefined
      const attachmentId = flags.get("--attachment") as string | undefined
      if (kernel === null || sessionId === undefined || attachmentId === undefined) throw new CommandFailure("usage", usageOf("watch"))
      await watchKernel({ socket, kernel, sessionId, attachmentId, from: parseEventId(flags.get("--from")) }, line => console.log(line))
    } else if (terminalVerb) {
      kernel = (flags.get("--kernel") as string | undefined) ?? null
      const terminalFlags: TerminalFlags = {
        cols: flags.get("--cols"), rows: flags.get("--rows"), title: flags.get("--title"), session: flags.get("--session"), directory: flags.get("--directory"),
        terminal: flags.get("--terminal"), since: flags.get("--since"), waitMs: flags.get("--wait-ms"), for: flags.get("--for"),
        timeout: flags.get("--timeout"), hostAgent: flags.get("--host-agent"), noEnter: flags.has("--no-enter"),
      }
      // A wait, a long read or a send that waits for its output is answered when the wait ends:
      // the request may take that long, plus the usual margin.
      const waitSeconds = Math.ceil(waitMsOf(terminalVerb, terminalFlags) / 1000)
      const timeoutSeconds = terminalVerb === "wait" || terminalVerb === "read" || waitSeconds > 0
        ? waitSeconds + DEFAULT_TIMEOUT_SECONDS
        : parseTimeout(flags.get("--timeout"))
      const result = await withKernel({ socket, timeoutSeconds: Math.min(timeoutSeconds, 240 + DEFAULT_TIMEOUT_SECONDS), kernel: kernel ?? undefined }, send =>
        runTerminalVerb(terminalVerb as TerminalVerb, terminalVerb === "open" ? program : positionals, terminalFlags, send))
      console.log(JSON.stringify(result))
      if (terminalVerb === "open" && program.length > 0 && !terminalFlags.session && !terminalFlags.directory) {
        process.stderr.write(`${ONE_OFF_COMMAND_HINT}\n`)
      }
    } else if (command === "files" && verb) {
      kernel = (flags.get("--kernel") as string | undefined) ?? null
      const explicitTimeout = flags.has("--timeout") ? parseTimeout(flags.get("--timeout")) : undefined
      const timeoutSeconds = explicitTimeout ?? DEFAULT_TIMEOUT_SECONDS
      const maxTimeoutSeconds = explicitTimeout ?? FILE_HASH_TIMEOUT_SECONDS
      const peerRaw = flags.get("--peer")
      const peers = Array.isArray(peerRaw) ? peerRaw : typeof peerRaw === "string" ? [peerRaw] : []
      const nameRaw = flags.get("--name")
      const name = typeof nameRaw === "string" ? nameRaw : undefined
      const result = await withKernel(
        {
          socket,
          timeoutSeconds,
          maxTimeoutSeconds,
          requestTimeoutSeconds: body => filesRequestTimeoutSeconds(body, explicitTimeout),
          kernel: kernel ?? undefined,
        },
        send => runFilesVerb(verb, positionals, {
          sha256: flags.has("--sha256"),
          overwrite: flags.has("--overwrite"),
          ...(name !== undefined ? { name } : {}),
          peers,
        }, send),
      )
      console.log(JSON.stringify(result))
    } else {
      // One --kernel is one kernel (or "all"); repeated, they are a list answered one entry per kernel.
      const named = repeated.get("--kernel") ?? []
      const target = kernelTargetOf(named)
      kernel = named.length > 0 ? named.join(",") : null
      const body = parseRequestBody(await readStdin())
      const timeoutSeconds = parseTimeout(flags.get("--timeout"))
      const commandId = flags.get("--command-id") as string | undefined
      if (flags.has("--no-subscribe")) {
        const variant = ["CreateSession", "SpawnAgent", "SpawnAgents"].find(name => Object.hasOwn(body, name))
        if (!variant || !isPlainRecord(body[variant])) throw new CommandFailure("usage", "--no-subscribe applies to CreateSession, SpawnAgent or SpawnAgents")
        ;(body[variant] as Record<string, unknown>).no_subscribe = true
      }
      const response = await sendRequest(body, { socket, timeoutSeconds, kernel: target, commandId })
      console.log(JSON.stringify(response))
    }
  } catch (error) {
    reportFailure(error, kernel)
  }
  return true
}

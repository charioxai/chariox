import timers from "node:timers/promises"
import type { Readable, Writable } from "node:stream"
import type { CommandTarget, ExecOutcome, RunCommandOperation, RunCommandResult } from "@chariox/kernel-client/kernel-types"
import { runCommandMinimumProtocolVersion, runCommandRequest } from "@chariox/kernel-client/ipc-requests"
import { KernelProtocolMinimumError, withProtocolMinimum } from "./protocol-minimum-diagnostic.js"
import { LocalIpcError } from "@chariox/kernel-client/ipc"
import { failureOf, lostInFlight } from "./kernel-command-failure.js"
import { CommandFailure } from "./agent-command-table.js"
import type { SendRequest } from "./kernel-files.js"

const CHUNK_BYTES = 256 * 1024
// Existing kernel reader lease (room_exec/lease.rs) and the retired CLI's read retry cadence.
const READER_LEASE_MS = 300_000
const READ_RETRY_MS = 2_000

export type ExecOptions = { session?: string | undefined; workspace?: string | undefined; hostAgent?: string | undefined; timeoutSeconds?: number | undefined; directory?: string | undefined; stdinFile?: string | undefined; command: readonly string[] }
export type ExecIo = { stdin: Readable | undefined; stdout: Writable; stderr: Writable; signals?: NodeJS.Process }

type Reply = { RunCommand: { result: RunCommandResult } }

function codeOf(error: unknown): string | undefined {
  return error && typeof error === "object" && "code" in error ? String(error.code) : undefined
}

function write(stream: Writable, bytes: Buffer, signal: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    const abort = () => reject(new CommandFailure("exec_interrupted", "command interrupted"))
    if (signal.aborted) return abort()
    // Keep this listener until the pending write settles, including after an
    // interrupt: a pipe may report EPIPE after the command already returned.
    const failed = (error: Error) => { signal.removeEventListener("abort", abort); reject(error) }
    stream.once("error", failed)
    signal.addEventListener("abort", abort, { once: true })
    try {
      stream.write(bytes, error => {
        signal.removeEventListener("abort", abort)
        if (error) reject(error)
        else { stream.off("error", failed); resolve() }
      })
    } catch (error) {
      stream.off("error", failed)
      signal.removeEventListener("abort", abort)
      reject(error)
    }
  })
}

type LaunchWait = { reason: "memory" | "disk"; need_bytes: number; free_bytes: number }

// The kernel's own wording for sizes (process_resources/waits.rs `size`).
function size(bytes: number): string {
  if (bytes !== 0 && bytes < 1024 ** 3) return `${Math.round(bytes / 1024 ** 2)} MB`
  const tenths = Math.round(bytes * 10 / 1024 ** 3)
  return tenths % 10 === 0 ? `${tenths / 10} GB` : `${Math.floor(tenths / 10)}.${tenths % 10} GB`
}

function waitWords(wait: LaunchWait): string {
  return `${wait.reason === "disk" ? "disk space" : "memory"} (about ${size(wait.need_bytes)} needed, ${size(wait.free_bytes)} free)`
}

function recoveryRead<T>(pending: Promise<T>, remaining: number, failure: unknown, signal: AbortSignal): Promise<T> {
  return new Promise((resolve, reject) => {
    const interrupted = () => { cleanup(); reject(new CommandFailure("exec_interrupted", "command interrupted")) }
    const timer = setTimeout(() => { cleanup(); reject(failure) }, remaining)
    const cleanup = () => { clearTimeout(timer); signal.removeEventListener("abort", interrupted) }
    signal.addEventListener("abort", interrupted, { once: true })
    if (signal.aborted) interrupted()
    pending.then(value => { cleanup(); resolve(value) }, error => { cleanup(); reject(error) })
  })
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function ownRecord(value: unknown, key: string): Record<string, unknown> | undefined {
  if (!isPlainRecord(value) || !Object.hasOwn(value, key)) return undefined
  const child = value[key]
  return isPlainRecord(child) ? child : undefined
}

/** One command, concurrent bounded pipes, and no replay of an uncertain start. */
export async function runExec(options: ExecOptions, send: SendRequest, io: ExecIo): Promise<number> {
  const blankOptional = (value: string | undefined) => value !== undefined && !value.trim()
  if (
    (options.session && options.workspace)
    || options.command.length === 0
    || !options.command[0]?.trim()
    || (options.hostAgent && !options.session)
    || ((options.directory !== undefined || options.stdinFile !== undefined) && Boolean(options.session || options.workspace))
    || blankOptional(options.session)
    || blankOptional(options.workspace)
    || blankOptional(options.hostAgent)
    || blankOptional(options.directory)
    || blankOptional(options.stdinFile)
    || (options.timeoutSeconds !== undefined && (!Number.isFinite(options.timeoutSeconds) || options.timeoutSeconds <= 0))
  ) {
    throw new CommandFailure("usage", "Usage: chariox exec [--kernel NAME] [--session ROOM [--host-agent AGENT] | --workspace PATH] [--timeout SECONDS] -- argv...")
  }
  const target: CommandTarget = options.session
    ? options.hostAgent
      ? { kind: "agent_slice", session_id: options.session, agent_id: options.hostAgent }
      : { kind: "room_workspace", session_id: options.session }
    : { kind: "kernel" }
  const request = async (operation: RunCommandOperation): Promise<RunCommandResult> => {
    const body = runCommandRequest(target, operation)
    try {
      const response = await withProtocolMinimum(() => send(body), {
        capability: "Command execution", requestVariant: "RunCommand",
        minimumProtocolVersion: runCommandMinimumProtocolVersion,
      })
      const runCommand = ownRecord(response, "RunCommand")
      const result = ownRecord(runCommand, "result")
      if (!result || !Object.hasOwn(result, "result") || typeof result.result !== "string") {
        throw new CommandFailure("kernel_error", "kernel returned an unexpected RunCommand response")
      }
      return result as unknown as RunCommandResult
    } catch (error) {
      if (error instanceof KernelProtocolMinimumError) throw new CommandFailure("kernel_incompatible", error.message)
      const failure = failureOf(error)
      if (failure.code === "kernel_request_timeout") {
        const phase = operation.operation
        const message = failure.message.includes(phase)
          ? failure.message
          : `timed out during ${phase}: ${failure.message}`
        throw new CommandFailure(failure.code, message, { ...failure.details, phase })
      }
      throw error
    }
  }
  let execId: string | undefined
  let offset = 0
  let cursor = 0
  let completed = false
  let stopped = false
  let interrupted: number | undefined
  const stopInput = new AbortController()
  const stopOutput = new AbortController()
  const stopClose = new AbortController()
  let cancellation: Promise<unknown> | undefined
  let confirmedReadAt = Date.now()
  const commandDeadline = confirmedReadAt + Math.ceil((options.timeoutSeconds ?? 30) * 1000)
  const RETRYABLE_LINK_LOSS_CODES = new Set([
    "kernel_connection_lost",
    "kernel_unreachable",
    "kernel_offline",
    "kernel_request_timeout",
    "kernel_outcome_unknown",
  ])
  const recoveryRemainingMs = () => Math.min(commandDeadline, confirmedReadAt + READER_LEASE_MS) - Date.now()
  const readOutput = async (waitMs: number) => {
    let recovering = false
    let lastFailure: unknown
    for (;;) {
      const requestedAt = Date.now()
      const remaining = Math.min(commandDeadline, confirmedReadAt + READER_LEASE_MS) - requestedAt
      if (recovering && remaining <= 0) throw lastFailure
      if (stopped) throw new CommandFailure("exec_interrupted", "command interrupted")
      try {
        const pending = request({ operation: "exec_read", exec_id: execId!, after_cursor: cursor, wait_ms: waitMs })
        const response = recovering ? await recoveryRead(pending, remaining, lastFailure, stopOutput.signal) : await pending
        confirmedReadAt = Math.max(confirmedReadAt, requestedAt)
        return response
      } catch (error) {
        if (stopped) throw new CommandFailure("exec_interrupted", "command interrupted")
        if (!RETRYABLE_LINK_LOSS_CODES.has(failureOf(error).code)) throw error
        recovering = true
        lastFailure = error
        const remaining = recoveryRemainingMs()
        if (remaining <= 0) throw error
        try { await timers.setTimeout(Math.min(READ_RETRY_MS, remaining), undefined, { signal: stopOutput.signal }) }
        catch { throw new CommandFailure("exec_interrupted", "command interrupted") }
      }
    }
  }
  const interrupt = (signal: number) => {
    interrupted = signal
    stopped = true
    stopInput.abort()
    stopOutput.abort()
    stopClose.abort()
    if (execId && !cancellation) {
      cancellation = request({ operation: "exec_cancel", exec_id: execId })
      // The read loop reports a refusal or a lost connection with resume details.
      cancellation.catch(() => undefined)
    }
  }
  const onInt = () => interrupt(2)
  const onTerm = () => interrupt(15)
  const onHup = () => interrupt(1)
  const signals = io.signals
  signals?.on("SIGINT", onInt)
  signals?.on("SIGTERM", onTerm)
  signals?.on("SIGHUP", onHup)
  try {
    const directory = options.directory ?? options.workspace
    const opened = await request({
      operation: "exec_open", command: options.command,
      ...(directory !== undefined ? { directory } : {}),
      ...(options.stdinFile !== undefined ? { stdin_file: options.stdinFile } : {}),
      timeout_ms: Math.ceil((options.timeoutSeconds ?? 30) * 1000),
    })
    if (opened.result !== "exec_opened" || !opened.exec_id) throw new Error("kernel returned no exec ID")
    execId = opened.exec_id
    if (stopped) interrupt(interrupted ?? 15)
    const inputRequest = async (operation: RunCommandOperation) => {
      for (;;) {
        if (stopped) return
        try { return await request(operation) } catch (error) {
          if (stopped) return
          if (codeOf(error) === "exec_stdin_closed") return
          if (codeOf(error) === "exec_input_busy") {
            await timers.setTimeout(10, undefined, { signal: stopInput.signal }).catch(() => undefined)
            continue
          }
          if (!RETRYABLE_LINK_LOSS_CODES.has(failureOf(error).code)) throw error
          const remaining = recoveryRemainingMs()
          if (remaining <= 0) throw error
          await timers.setTimeout(Math.min(READ_RETRY_MS, remaining), undefined, { signal: stopInput.signal }).catch(() => undefined)
        }
      }
    }
    // Destroying stdin is local cleanup: it releases an idle terminal read when
    // a command exits without consuming input or the user interrupts it.
    const feeding = (async () => {
      try {
        for await (const input of io.stdin ?? []) {
          const bytes = Buffer.isBuffer(input) ? input : Buffer.from(input)
          for (let start = 0; start < bytes.length && !stopped; start += CHUNK_BYTES) {
            const chunk = bytes.subarray(start, start + CHUNK_BYTES)
            const response = await inputRequest({ operation: "exec_write", exec_id: execId, offset, data_base64: chunk.toString("base64") })
            if (!response) return
            if (response.result !== "exec_input" || response.next_offset !== offset + chunk.length) throw new Error("kernel acknowledged an unexpected stdin offset")
            offset = response.next_offset
          }
          if (stopped) return
        }
        await inputRequest({ operation: "exec_stdin_close", exec_id: execId, offset })
      } catch (error) {
        if (!stopped) throw error
      }
    })()
    // A held launch has no output yet; its reason is in the target's command
    // list. Asked only until the command is seen to start, one lookup at a
    // time, and beside the read loop: a stalled lookup or a backpressured
    // stderr must not stop reading output or renewing the reader lease. The
    // lookup runs apart from the notice write, so `held` stays current while
    // a notice waits; at most one notice write is in flight.
    let started = false
    let held: LaunchWait | undefined
    let shown: LaunchWait["reason"] | undefined
    let looking: Promise<void> | undefined
    let noticing: Promise<void> | undefined
    let noticeFailure: unknown
    const lookUpHold = async () => {
      // Past the deadline the last hold seen is the one the timeout names.
      const remaining = commandDeadline - Date.now()
      if (remaining <= 0) return
      const listed = await recoveryRead(request({ operation: "exec_list" }), remaining, undefined, stopOutput.signal).catch(() => undefined)
      if (listed?.result !== "exec_listed") return
      const state = listed.execs.find(exec => exec.exec_id === execId)?.state
      if (!state || started) return
      // A launch only starting (placed on another kernel that has not confirmed it) may still be held there.
      if (state.kind === "starting") return
      if (state.kind !== "queued") { started = true; return }
      held = state.wait
      if (noticing || shown === held.reason) return
      shown = held.reason
      noticing = write(io.stderr, Buffer.from(`chariox: the command is waiting to start for ${waitWords(held)} on its kernel; it starts by itself when there is room, or Start now in Machines runs it at once.\n`), stopOutput.signal)
        .catch(error => { if (!stopped) noticeFailure = error })
        .finally(() => { noticing = undefined })
    }
    const reading = (async () => {
      for (;;) {
        const response = await readOutput(1000)
        if (response.result !== "exec_output") throw new Error("kernel returned no exec output")
        const output = ownRecord(response, "output") as (Extract<RunCommandResult, { result: "exec_output" }>["output"]) | undefined
        if (!output || !Object.hasOwn(output, "chunks") || !Array.isArray(output.chunks) || typeof output.next_cursor !== "number" || !Number.isSafeInteger(output.next_cursor)) {
          throw new Error("kernel returned malformed exec output")
        }
        const consumed = new AbortController()
        const renewing = (async () => {
          while (!consumed.signal.aborted) {
            await timers.setTimeout(60_000, undefined, { signal: consumed.signal }).catch(() => undefined)
            if (consumed.signal.aborted) return
            // A local consumer may stall beyond the reader lease. Acknowledge
            // only bytes already written, leaving this page available to resume.
            await readOutput(0)
          }
        })()
        try {
          await Promise.race([renewing, (async () => {
            for (const chunk of output.chunks) {
              if (chunk.cursor !== cursor + 1) throw new Error("kernel returned unordered exec output")
              await write(chunk.stream === "stdout" ? io.stdout : io.stderr, Buffer.from(chunk.data_base64, "base64"), stopOutput.signal)
              cursor = chunk.cursor
            }
          })()])
        } finally {
          consumed.abort()
          // Settle an in-flight renewal before the next read acknowledges more.
          await renewing
        }
        if (noticeFailure !== undefined) throw noticeFailure
        if (output.next_cursor !== cursor) throw new Error("kernel returned an unexpected exec cursor")
        if (output.outcome) return output.outcome
        if (output.chunks.length > 0) started = true
        else if (!started && !looking) {
          looking = lookUpHold()
            .catch(error => { if (!stopped) noticeFailure = error })
            .finally(() => { looking = undefined })
        }
      }
    })()
    // Either pipe can fail first; observe both promises without leaving an
    // unhandled rejection while the other is backpressured.
    const inputFailure = feeding.then(() => new Promise<never>(() => {}))
    let outcome: ExecOutcome
    try { outcome = await Promise.race([reading, inputFailure]) } finally {
      stopped = true
      stopInput.abort()
      stopOutput.abort()
      io.stdin?.destroy()
      feeding.catch(() => undefined)
      reading.catch(() => undefined)
    }
    if (cancellation) await cancellation
    for (;;) {
      try {
        await request({ operation: "exec_close", exec_id: execId })
        break
      } catch (error) {
        if (interrupted !== undefined || !RETRYABLE_LINK_LOSS_CODES.has(failureOf(error).code)) throw error
        const remaining = recoveryRemainingMs()
        if (remaining <= 0) throw error
        try { await timers.setTimeout(Math.min(READ_RETRY_MS, remaining), undefined, { signal: stopClose.signal }) }
        catch { throw new CommandFailure("exec_interrupted", "command interrupted") }
      }
    }
    completed = true
    if (interrupted !== undefined) return 128 + interrupted
    if (outcome.kind === "failed") throw new Error(outcome.message)
    if (outcome.kind === "memory_limit") throw new CommandFailure("memory_limit", `command stopped at its memory limit (${outcome.limit_bytes} bytes)`)
    if (outcome.kind === "timed_out") {
      const elapsed = `command didn't finish in ${outcome.timeout_ms / 1000} s`
      const phase = outcome.phase ?? (outcome.exit.kind === "not_started" ? (held ? "admission_wait" : "spawning") : "running")
      const during = outcome.phase ? ` during ${outcome.phase}` : ""
      if (outcome.exit.kind === "not_started") {
        throw new CommandFailure(
          "exec_timed_out",
          `${elapsed}${during} and did not start before the deadline${held ? `: it was last seen waiting for ${waitWords(held)}` : ""}`,
          { outcome, phase },
        )
      }
      const status = outcome.exit.kind === "exited" ? `exit code ${outcome.exit.code}` : `signal ${outcome.exit.signal}`
      throw new CommandFailure("exec_timed_out", `${elapsed} and was stopped (${status})${during}`, { outcome, phase })
    }
    return outcome.kind === "exited" ? outcome.code : 128 + outcome.signal
  } catch (error) {
    // A probed grant-ending loss can follow admission; it is not a server refusal.
    const uncertainOpen = ["kernel_request_timeout", "kernel_connection_lost", "kernel_outcome_unknown"].includes(codeOf(error) ?? "")
    const definiteRefusal = !uncertainOpen && (error instanceof LocalIpcError
      ? error.operation === "handle kernel response" && !lostInFlight(error)
      : /^(exec_|kernel_incompatible$)/.test(codeOf(error) ?? ""))
    if (!execId && definiteRefusal) completed = true
    if (execId && codeOf(error) === "exec_interrupted" && interrupted !== undefined) {
      try {
        if (cancellation) await cancellation
        await request({ operation: "exec_close", exec_id: execId })
        completed = true
        return 128 + interrupted
      } catch (cancelError) { error = cancelError }
    }
    // A broken local pipe is a definite reason to stop the remote producer.
    if (execId && /^E[A-Z]+$/.test(codeOf(error) ?? "")) {
      try { await request({ operation: "exec_close", exec_id: execId }); completed = true } catch { /* Resume details below retain uncertain cleanup. */ }
    }
    const failure = failureOf(error)
    throw new CommandFailure(failure.code, failure.message, {
      ...failure.details, target, exec_id: execId ?? null, stdin_offset: offset, output_cursor: cursor,
      ...(!completed ? { next_step: execId
        ? "resume this command with RunCommand exec_read, or exec_close to stop it; do not rerun an uncertain command"
        : "list commands on this target with RunCommand exec_list before retrying" } : {}),
    })
  } finally {
    stopped = true
    stopInput.abort()
    signals?.off("SIGINT", onInt)
    signals?.off("SIGTERM", onTerm)
    signals?.off("SIGHUP", onHup)
  }
}

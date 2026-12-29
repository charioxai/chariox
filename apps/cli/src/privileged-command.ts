// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { CommandFailure, parseArguments, usageOf } from "./agent-command-table.js"
import { envDaemonSocket, reportFailure } from "./kernels-command.js"
import { LocalIpcClient } from "@chariox/kernel-client/ipc"
import { defaultKernelEndpoint } from "./cli-options.js"
import { kernelUnixClient } from "./kernel-unix-client.js"

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

export function parsePrivilegedRun(argv: readonly string[]) {
  const separator = argv.indexOf("--")
  if (separator < 0 || separator === argv.length - 1) throw new CommandFailure("usage", `${usageOf("privileged run")} -- argv...`)
  const { flags } = parseArguments("privileged run", argv.slice(0, separator))
  const id = flags.get("--entry")
  if (typeof id !== "string" || !id.trim()) throw new CommandFailure("usage", "--entry needs a Vault entry id or unique name")
  const machine = flags.get("--machine")
  if (flags.has("--machine") && (typeof machine !== "string" || !machine.trim())) {
    throw new CommandFailure("usage", "--machine needs a non-empty machine name or id")
  }
  const timeout = flags.get("--timeout")
  const timeoutRaw = typeof timeout === "string" ? timeout.trim() : ""
  const timeout_seconds = timeout === undefined
    ? undefined
    : (/^\d+$/.test(timeoutRaw) ? Number(timeoutRaw) : Number.NaN)
  if (timeout_seconds !== undefined && (!Number.isSafeInteger(timeout_seconds) || timeout_seconds < 1 || timeout_seconds > 240)) {
    throw new CommandFailure("usage", "--timeout needs an integer from 1 to 240 seconds")
  }
  return {
    request: { OwnerVault: { action: "run_privileged", id, argv: argv.slice(separator + 1),
      ...(flags.has("--machine") ? { machine } : {}),
      ...(timeout_seconds === undefined ? {} : { timeout_seconds }),
    } },
    options: { socket: flags.get("--socket") as string | undefined },
  }
}

export async function runPrivilegedCommand(argv: readonly string[]): Promise<boolean> {
  if (argv[0] !== "privileged") return false
  try {
    if ((argv.length === 2 || argv.length === 3) && argv.at(-1) === "--help") {
      console.log(`${usageOf("privileged run")} -- argv...\nThe kernel supplies the machine-bound sudo password from the Vault. Output is JSON with masked stdout and stderr.`)
      return true
    }
    if (argv[1] !== "run") throw new CommandFailure("usage", `${usageOf("privileged run")} -- argv...`)
    const { request, options } = parsePrivilegedRun(argv.slice(2))
    // The run may take 240 seconds plus the kernel's sudo grace. Never
    // replay it automatically after an uncertain result: it has side effects.
    const socket = options.socket ?? envDaemonSocket()
    const client = socket ? kernelUnixClient(socket) : new LocalIpcClient(defaultKernelEndpoint(), {
      controlRequestRetryDeadlineMs: 0, controlResponseStallMs: 300000,
    })
    try {
      const reply = await client.send<unknown>(request)
      const vault = isPlainRecord(reply) && Object.hasOwn(reply, "OwnerVault") ? reply.OwnerVault : undefined
      const result = isPlainRecord(vault) && Object.hasOwn(vault, "result") ? vault.result : undefined
      const outcome = isPlainRecord(result) && Object.hasOwn(result, "outcome") ? result.outcome : undefined
      if (!isPlainRecord(result) || result.action !== "privileged_run" || !isPlainRecord(outcome)) {
        throw new Error("kernel returned no privileged run outcome")
      }
      console.log(JSON.stringify(outcome))
      const exitCode = outcome.exit_code
      process.exitCode = typeof exitCode === "number" && Number.isInteger(exitCode) ? exitCode : 1
    } finally { await client.close() }
  } catch (error) { reportFailure(error) }
  return true
}

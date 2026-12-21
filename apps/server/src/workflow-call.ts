#!/usr/bin/env node
import { realpathSync } from "node:fs"
import { readFile } from "node:fs/promises"
import { resolve } from "node:path"
import process from "node:process"
import { fileURLToPath } from "node:url"

import {
  invokePublicationInput,
  loadGatewayPublicationConfig,
  loadPublicationConfig,
  loadPublicationConfigFromKernel,
  loadPublicationPackageConfig,
  type WorkflowPublicationConfig,
} from "./index.js"

const MAX_STDIN_BYTES = 10 * 1024 * 1024

export type CallOptions = {
  configPath?: string
  packagePath?: string
  hookId?: string
  kernelUrl?: string
  sessionId?: string
  publicationId?: string
  inputJson?: string
  inputFile?: string
  mode?: "sync" | "async"
}

async function main() {
  const options = parseArgs(process.argv.slice(2))
  const publication = await loadPublication(options)
  const input = await loadInput(options)
  const invocationOptions = {
    input,
    requestIdPrefix: "ipc",
    ...(options.mode ? { mode: options.mode } : {}),
  }
  const result = await invokePublicationInput(publication, {
    ...invocationOptions,
  })
  process.stdout.write(`${JSON.stringify({
    ...result,
    runtime_session_id: publication.session_id,
    source_session_id: publication.source_session_id ?? null,
  }, null, 2)}\n`)
}

export function parseWorkflowCallArgs(args: string[]): CallOptions {
  const options: CallOptions = {}
  const positionals: string[] = []
  for (let index = 0; index < args.length; index += 1) {
    const arg = args[index]
    if (arg === "--config") {
      options.configPath = requireValue(args[++index], arg)
    } else if (arg === "--package") {
      options.packagePath = requireValue(args[++index], arg)
    } else if (arg === "--hook") {
      options.hookId = requireValue(args[++index], arg)
    } else if (arg === "--kernel-url") {
      options.kernelUrl = requireValue(args[++index], arg)
    } else if (arg === "--session-id") {
      options.sessionId = requireValue(args[++index], arg)
    } else if (arg === "--publication-id" || arg === "--publication") {
      options.publicationId = requireValue(args[++index], arg)
    } else if (arg === "--input") {
      options.inputJson = requireValue(args[++index], arg)
    } else if (arg === "--input-file") {
      options.inputFile = requireValue(args[++index], arg)
    } else if (arg === "--mode") {
      const mode = requireValue(args[++index], arg)
      if (mode !== "sync" && mode !== "async") throw new Error("--mode must be sync or async")
      options.mode = mode
    } else if (arg === "--help" || arg === "-h") {
      printHelp()
      process.exit(0)
    } else if (arg?.startsWith("-")) {
      throw new Error(`unknown option: ${arg}`)
    } else if (arg) {
      positionals.push(arg)
    }
  }
  if (positionals.length > 1) {
    throw new Error(`unexpected argument: ${positionals[1]}`)
  }
  if (!options.publicationId && positionals[0]) options.publicationId = positionals[0]
  if (
    !options.configPath &&
    !options.packagePath &&
    Boolean(options.sessionId) !== Boolean(options.publicationId)
  ) {
    throw new Error("--session-id and --publication-id must be provided together")
  }
  return options
}

function parseArgs(args: string[]): CallOptions {
  return parseWorkflowCallArgs(args)
}

function requireValue(value: string | undefined, option: string) {
  if (!value || value.trim().length === 0) throw new Error(`${option} requires a value`)
  return value
}

async function loadPublication(options: CallOptions): Promise<WorkflowPublicationConfig> {
  if (options.configPath) return loadPublicationConfig(options.configPath)
  if (options.packagePath) {
    const packageOptions: { kernelEndpoint?: string; hookId?: string; materialize?: boolean } = {
      materialize: true,
    }
    if (options.kernelUrl) packageOptions.kernelEndpoint = options.kernelUrl
    if (options.hookId) packageOptions.hookId = options.hookId
    return loadPublicationPackageConfig(options.packagePath, packageOptions)
  }
  if (options.sessionId && options.publicationId) {
    return loadPublicationConfigFromKernel(options.sessionId, options.publicationId, options.kernelUrl ?? defaultKernelEndpoint())
  }
  const fromEnv = await loadGatewayPublicationConfig()
  if (fromEnv) return fromEnv
  throw new Error("publication not specified; use --config or --session-id plus --publication-id")
}

async function loadInput(options: CallOptions): Promise<unknown> {
  if (options.inputJson !== undefined) return parseJsonInput(options.inputJson, "--input")
  if (options.inputFile) {
    const text = options.inputFile === "-"
      ? await readWorkflowCallStdin(process.stdin)
      : await readFile(options.inputFile, "utf8")
    return text.trim() ? parseJsonInput(text, options.inputFile === "-" ? "stdin" : `--input-file (${options.inputFile})`) : {}
  }
  if (!process.stdin.isTTY) {
    const text = await readWorkflowCallStdin(process.stdin)
    return text.trim() ? parseJsonInput(text, "stdin") : {}
  }
  return {}
}

function parseJsonInput(text: string, source: string): unknown {
  try {
    return JSON.parse(text)
  } catch (error) {
    throw new Error(`invalid JSON from ${source}: ${error instanceof Error ? error.message : String(error)}`)
  }
}

export async function readWorkflowCallStdin(
  stream: AsyncIterable<Buffer | Uint8Array | string>,
  maxBytes = MAX_STDIN_BYTES,
): Promise<string> {
  const chunks: Buffer[] = []
  let totalBytes = 0
  for await (const chunk of stream) {
    const buffer = typeof chunk === "string" ? Buffer.from(chunk, "utf8") : Buffer.from(chunk)
    totalBytes += buffer.byteLength
    if (totalBytes > maxBytes) {
      throw new Error(`stdin input exceeds maximum size of ${maxBytes} bytes`)
    }
    chunks.push(buffer)
  }
  return Buffer.concat(chunks).toString("utf8")
}

export function defaultWorkflowCallKernelEndpoint(env: NodeJS.ProcessEnv = process.env): string {
  const configuredUrl = env.CHARIOX_KERNEL_URL?.trim()
  if (configuredUrl) return configuredUrl
  const host = env.CHARIOX_KERNEL_HOST?.trim() || "127.0.0.1"
  const rawPort = env.CHARIOX_KERNEL_PORT?.trim() || "43118"
  const port = Number(rawPort)
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    throw new Error(`CHARIOX_KERNEL_PORT must be an integer between 1 and 65535 (got "${rawPort}")`)
  }
  return `ws://${host}:${port}`
}

function defaultKernelEndpoint() {
  return defaultWorkflowCallKernelEndpoint(process.env)
}

function isDirectExecution(): boolean {
  const entry = process.argv[1]
  if (!entry) return false
  const selfPath = fileURLToPath(import.meta.url)
  try {
    return realpathSync(entry) === realpathSync(selfPath)
  } catch {
    return resolve(entry) === resolve(selfPath)
  }
}

function printHelp() {
  process.stdout.write([
    "usage: chariox-workflow-call [publication-id] [options]",
    "",
    "Options:",
    "  --config <path>             Load exported publication.config.json",
    "  --package <path>            Load exported publication package directory or publication.json",
    "  --hook <id>                 Select a hook from the publication package",
    "  --session-id <id>           Kernel session id for kernel-owned publication lookup",
    "  --publication-id <id>       Kernel-owned publication id/ref",
    "  --kernel-url <url>          Kernel WebSocket URL",
    "  --input <json>              JSON input payload",
    "  --input-file <path|->       JSON input file or stdin",
    "  --mode <sync|async>         Override invocation mode",
    "",
  ].join("\n"))
}

if (isDirectExecution()) {
  main().catch((error) => {
    process.stderr.write(`${error instanceof Error ? error.message : String(error)}\n`)
    process.exit(1)
  })
}

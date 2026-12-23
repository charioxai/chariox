import { setTimeout as sleep } from "node:timers/promises"
import type { RuntimeProviderRun } from "../cli-types.js"
import { LocalIpcClient } from "../ipc.js"
import {
  getProviderRunRequest,
  launchProviderRunRequest,
} from "../ipc-requests.js"

export type NativeProviderRunBinding = {
  structuredEndpoint?: string | null
  providerSessionId?: string | null
  nativeTui?: boolean | null
  serverPassword?: string
}

export async function requestNativeProviderRunLaunch(
  client: LocalIpcClient,
  options: {
    sessionId: string
    provider: string
    accountProfile?: string
    model: string
    effort: string
    agentId: string
    native?: NativeProviderRunBinding
  },
): Promise<RuntimeProviderRun> {
  const nativeBinding = {
    ...(options.native?.structuredEndpoint !== undefined ? { structuredEndpoint: options.native.structuredEndpoint } : {}),
    ...(options.native?.providerSessionId !== undefined ? { providerSessionId: options.native.providerSessionId } : {}),
    ...(options.native?.serverPassword !== undefined ? { serverPassword: options.native.serverPassword } : {}),
    nativeTui: true,
  }
  const response = await client.send<Record<string, unknown>>(
    launchProviderRunRequest(
      options.sessionId,
      options.provider,
      options.accountProfile ?? "default",
      options.model,
      options.effort,
      options.agentId,
      nativeBinding,
    ),
  )
  const isLaunched = Boolean(
    response && typeof response === "object" && !Array.isArray(response) && Object.hasOwn(response, "ProviderRunLaunched"),
  )
  return isLaunched
    ? expectVariant<{ provider_run: RuntimeProviderRun }>(response, "ProviderRunLaunched").provider_run
    : expectVariant<{ provider_run: RuntimeProviderRun }>(response, "ProviderRunLaunchAccepted").provider_run
}

export async function getNativeProviderRun(
  client: LocalIpcClient,
  providerRunId: string,
): Promise<RuntimeProviderRun> {
  const response = await client.send<Record<string, unknown>>(getProviderRunRequest(providerRunId))
  return expectVariant<{ provider_run: RuntimeProviderRun }>(response, "ProviderRun").provider_run
}

// MP-08 / MP-10: LaunchAccepted contains planned metadata. Running is
// published only after the kernel finishes initializing the provider runtime.
export async function waitForNativeProviderRunReady(
  client: LocalIpcClient,
  providerRunId: string,
  options: { timeoutMs?: number, pollIntervalMs?: number, allowParkedEndpoint?: boolean } = {},
): Promise<RuntimeProviderRun> {
  const timeoutMs = typeof options.timeoutMs === "number" && Number.isFinite(options.timeoutMs) && options.timeoutMs > 0
    ? options.timeoutMs
    : 60_000
  const pollIntervalMs = typeof options.pollIntervalMs === "number" && Number.isFinite(options.pollIntervalMs)
    ? Math.min(5_000, Math.max(10, Math.floor(options.pollIntervalMs)))
    : 250
  const deadline = Date.now() + timeoutMs
  let latest: RuntimeProviderRun | null = null
  const timeoutError = () => new Error(`timed out waiting for Codex provider run to become ready: ${providerRunId} (${latest?.state ?? "unknown"})`)
  while (Date.now() < deadline) {
    let timeout: ReturnType<typeof setTimeout> | undefined
    try {
      latest = await Promise.race([
        getNativeProviderRun(client, providerRunId),
        new Promise<never>((_resolve, reject) => {
          timeout = setTimeout(() => reject(timeoutError()), Math.max(0, deadline - Date.now()))
          timeout.unref?.()
        }),
      ])
    } finally {
      clearTimeout(timeout)
    }
    if (Date.now() >= deadline) throw timeoutError()
    if (options.allowParkedEndpoint && latest.state === "Parked" && latest.structured_endpoint) return latest
    if (latest.state === "Ended" || latest.state === "Parked") {
      throw new Error(`Codex provider run ${latest.state.toLowerCase()} before attach was ready: ${providerRunId}`)
    }
    if (latest.state === "Running") return latest
    await sleep(Math.min(pollIntervalMs, Math.max(0, deadline - Date.now())))
  }
  throw timeoutError()
}

function expectVariant<T>(response: Record<string, unknown>, variant: string): T {
  if (!response || typeof response !== "object" || Array.isArray(response) || !Object.hasOwn(response, variant)) {
    throw new Error(`expected ${variant} response, received ${JSON.stringify(response)}`)
  }
  return response[variant] as T
}

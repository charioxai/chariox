import { resolve as resolvePath } from "node:path"
import process from "node:process"
import { pathToFileURL } from "node:url"

import Fastify from "fastify"
import { asksPrompt, asksSomething, isPrefetch, refusePrefetch } from "@chariox/agent-trigger-gateway/start-rule"
import {
  consumeKernelLocalAuthTokenFromEnv,
  LocalIpcClient,
} from "@chariox/kernel-client/ipc"
import {
  registerWorkflowPublicationEndpointRequest,
} from "@chariox/kernel-client/ipc-requests"

import {
  defaultKernelEndpoint,
  invokeKernelWorkflow,
} from "./kernel-publication-client.js"
import { CharioxLogger, createProcessLogger } from "./logging.js"
import {
  consumeAgentAppAuditUrlFromEnv,
  installAgentAppRoutes,
  isAgentAppPublication,
} from "./publication-agent-app.js"
import { validateAgentAppConfig } from "./publication-agent-app-schema.js"
import {
  authorizePublicationCallerRequest,
  PublicationCallerClaimsError,
  publicationCallerAuthorizationFailure,
  publicationCallerForRequest,
  publicationInvocationCaller,
  publicationInvocationRequestId,
} from "./publication-caller-claims.js"
import {
  forwardHumanHttpResult,
  HUMAN_HTTP_FORM_INVOKE_PATH,
  installHeadWithoutStart,
  installHumanHttpRoutes,
  shouldReturnHumanHtml,
} from "./publication-human-http.js"
import { exitWhenParentPipeCloses } from "./publication-parent-pipe.js"
import {
  assertWorkflowPublicationTransport,
  defaultPublicationConfig,
  loadGatewayPublicationConfig,
  publicationHttpMethods,
  publicationTakesRequests,
  resolveHttpsOptions,
} from "./publication-config.js"
import {
  publicationCloudBackendIngress,
  registerCloudPublicationDeploymentBackend,
} from "./publication-cloud-deployment.js"
import { forwardWorkflowResult } from "./publication-http-response.js"
import {
  isParseErrorPayload,
  parseAndValidateRequest,
  validateInput,
} from "./publication-parser.js"
import { installRawBodyParsers } from "./publication-raw-body-parsers.js"
import { pumpPublicationRuntime } from "./publication-runtime-pump.js"
import { publicationHealthDetails } from "./publication-provider-readiness.js"
import { publicationStatusPayload } from "./publication-status.js"
import { readConnectedPublicationOperationalStatus } from "./publication-cloud-operational-status.js"
import { installPublicationViewerRoutes, publicationViewerPage } from "./publication-viewer.js"
import type {
  GatewayDeps,
  GatewayRequest,
  NormalizedInvocation,
  PublicationInvocationOptions,
  WorkflowInvocationResult,
  WorkflowPublicationConfig,
} from "./publication-types.js"

// Keep the publication-only kernel capability in gateway memory so provider
// readiness subprocesses cannot inherit it.
consumeKernelLocalAuthTokenFromEnv()
consumeAgentAppAuditUrlFromEnv()

export type {
  PublicationInvocationOptions,
  WorkflowPublicationConfig,
} from "./publication-types.js"
export {
  loadGatewayPublicationConfig,
  loadPublicationConfig,
  loadPublicationConfigFromKernel,
  loadPublicationPackageConfig,
  materializePublicationConfig,
  publicationConfigFromKernelRecord,
  publicationConfigFromPackage,
} from "./publication-config.js"

export const buildServer = (config?: WorkflowPublicationConfig, deps: GatewayDeps = {}) => {
  const processLogger = createProcessLogger("workflow-gateway")
  const logger = processLogger.child("gateway.http")
  const publication = config ?? defaultPublicationConfig()
  assertWorkflowPublicationTransport(publication.transport)
  validateAgentAppConfig(publication.agent_app, { packageRoot: publication.package_root })
  const httpsOptions = resolveHttpsOptions(publication.tls)
  const app = Fastify({ logger: false, ...(httpsOptions ? { https: httpsOptions } : {}) } as never)
  const takesRequests = publicationTakesRequests(publication)
  installRawBodyParsers(app)
  if (takesRequests) {
    installHumanHttpRoutes(app, publication)
  }
  const humanRootHandlesViewer = isHumanRootGetPublication(publication)
  if (takesRequests && !isAgentAppPublication(publication) && !humanRootHandlesViewer) {
    installPublicationViewerRoutes(app, publication)
  }

  app.get("/health", async () => {
    logger.debug("handled health request")
    return {
      status: "ok",
      ...await publicationHealthDetails(publication, deps),
    }
  })

  app.get("/.well-known/chariox/publication/status", async (request, reply) => {
    try {
      const caller = authorizePublicationCallerRequest(request, publication)
      return await publicationStatusPayload(publication, deps, caller)
    } catch (error) {
      if (!(error instanceof PublicationCallerClaimsError)) throw error
      const failure = publicationCallerAuthorizationFailure(error)
      return reply.code(failure.statusCode).headers({ "cache-control": "no-store" }).send(failure.body)
    }
  })

  app.post(HUMAN_HTTP_FORM_INVOKE_PATH, async (request, reply) => {
    if (!takesRequests || (publication.transport && publication.transport !== "human_http")) {
      reply.code(404)
      return { error: "not found" }
    }
    const parsed = parseHumanHttpFormBody(request.body)
    if (!parsed.ok) {
      reply.code(400).headers({ "content-type": "application/json" })
      return { error: parsed.error }
    }
    const caller = publicationCallerForRequest(request)
    const invocation: NormalizedInvocation = {
      publication_id: publication.publication_id,
      request_id: publicationInvocationRequestId(caller),
      caller: publicationInvocationCaller(caller, { transport: "human_http_form" }),
      input: parsed.input,
      mode: publication.mode ?? "sync",
    }
    const result = deps.invokeWorkflow
      ? await deps.invokeWorkflow(invocation)
      : await invokeKernelWorkflow(publication, invocation)
    return forwardHumanHttpResult(reply, publication, result, invocation.request_id, true, invocation.input)
  })

  if (!takesRequests) {
    // Schedule-only and App-event publications have no ingress route; lifecycle APIs start their runtime.
  } else if (isAgentAppPublication(publication)) {
    installAgentAppRoutes(app, publication, deps)
  } else {
    const methods = publicationHttpMethods(publication)
    if (methods.includes("GET")) installHeadWithoutStart(app, publication.route ?? "/")
    for (const method of methods) {
      app.route({
        method,
        url: publication.route ?? "/",
        exposeHeadRoute: false,
        handler: async (request, reply) => {
          if (
            humanRootHandlesViewer
            && request.method === "GET"
            && (!asksForAStart(request.url, publication)
              || (shouldReturnHumanHtml(request as unknown as GatewayRequest, publication) && !hasHumanHttpPromptQuery(request.url)))
          ) {
            reply.type("text/html; charset=utf-8")
            return publicationViewerPage(publication)
          }
          if (isPrefetch(request)) return refusePrefetch(reply)
          const parsed = await parseAndValidateRequest(request as unknown as GatewayRequest, publication).catch((error) => {
            reply.code(request.method === "GET" && hasHumanHttpPromptQuery(request.url) ? (error instanceof Error && error.message.startsWith("GET URL exceeds") ? 414 : 422) : 400).headers({ "content-type": "application/json" })
            return { __chariox_parse_error: error instanceof Error ? error.message : String(error) }
          })
          if (isParseErrorPayload(parsed)) {
            return { error: parsed.__chariox_parse_error }
          }
          const caller = publicationCallerForRequest(request)
          const invocation: NormalizedInvocation = {
            http_method: request.method,
            publication_id: publication.publication_id,
            request_id: publicationInvocationRequestId(caller),
            caller: caller
              ? publicationInvocationCaller(caller, { transport: "human_http" })
              : { type: "anonymous" },
            input: parsed,
            mode: publication.mode ?? "sync",
          }
          const result = deps.invokeWorkflow
            ? await deps.invokeWorkflow(invocation)
            : await invokeKernelWorkflow(publication, invocation)
          if (shouldReturnHumanHtml(request as unknown as GatewayRequest, publication)) {
            return forwardHumanHttpResult(reply, publication, result, invocation.request_id, true, invocation.input)
          }
          return forwardWorkflowResult(reply, publication, result)
        },
      })
    }
  }

  app.addHook("onClose", async () => {
    logger.info("gateway closed")
  })

  return { app, logger }
}

function isHumanRootGetPublication(publication: WorkflowPublicationConfig) {
  const transport = publication.transport ?? "human_http"
  return transport === "human_http" && (publication.route ?? "/") === "/" && publicationHttpMethods(publication).includes("GET")
}

/** A GET has no body, so the JSON parser reads only its prompt; every other parser reads the rest of the query too. */
function asksForAStart(url: string, publication: WorkflowPublicationConfig) {
  return (publication.parser?.kind ?? "json") === "json"
    ? asksPrompt(url)
    : asksSomething(url, publication.input_schema?.properties)
}

function hasHumanHttpPromptQuery(url: string) {
  const queryIdx = url.indexOf("?")
  if (queryIdx === -1) return false
  return new URLSearchParams(url.slice(queryIdx + 1)).has("prompt")
}

function parseHumanHttpFormBody(body: unknown): { ok: true; input: Record<string, unknown> } | { ok: false; error: string } {
  if (!body || typeof body !== "object" || Array.isArray(body)) {
    return { ok: false, error: "expected JSON form payload" }
  }
  const record = body as Record<string, unknown>
  const prompt = typeof record.prompt === "string" ? record.prompt : ""
  const artifacts = Array.isArray(record.artifacts)
    ? record.artifacts.filter(isHumanHttpArtifact)
    : []
  if (!prompt.trim() && artifacts.length === 0) {
    return { ok: false, error: "prompt or artifact is required" }
  }
  return {
    ok: true,
    input: artifacts.length > 0 ? { prompt, artifacts } : { prompt },
  }
}

function isHumanHttpArtifact(value: unknown): value is Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false
  const record = value as Record<string, unknown>
  return typeof record.name === "string"
    && record.name.trim().length > 0
    && typeof record.type === "string"
    && typeof record.size_bytes === "number"
    && Number.isFinite(record.size_bytes)
    && record.size_bytes >= 0
    && typeof record.data_url === "string"
    && record.data_url.startsWith("data:")
}

export async function invokePublicationInput(
  publication: WorkflowPublicationConfig,
  options: PublicationInvocationOptions,
): Promise<WorkflowInvocationResult> {
  validateInput(options.input, publication.input_schema)
  const invocation: NormalizedInvocation = {
    publication_id: publication.publication_id,
    request_id: `${options.requestIdPrefix ?? "ipc"}_${Date.now()}_${Math.random().toString(16).slice(2)}`,
    caller: options.caller ?? {
      type: "ipc",
      proof: { transport: "ipc" },
    },
    input: options.input,
    mode: options.mode ?? publication.mode ?? "sync",
  }
  return options.deps?.invokeWorkflow
    ? await options.deps.invokeWorkflow(invocation)
    : await invokeKernelWorkflow(publication, invocation)
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolvePath(process.argv[1])).href) {
  exitWhenParentPipeCloses(process.env, process.stdin, () => process.exit(0))
  const config = await loadGatewayPublicationConfig()
  const { app, logger } = buildServer(config)
  const host = process.env.HOST ?? process.env.CHARIOX_PUBLICATION_HOST ?? "0.0.0.0"
  const port = Number(process.env.PORT ?? process.env.CHARIOX_PUBLICATION_PORT ?? 3000)
  logger.info("starting workflow gateway", { host, port })

  app
    .listen({ host, port })
    .then(async (address) => {
      logger.info("workflow gateway listening", { host, port, address })
      await registerServedPublicationEndpoint(config, host, port, logger)
      schedulePublicationEndpointRegistration(config, host, port, logger)
      schedulePublicationRuntimePump(config, logger)
    })
    .catch((error) => {
      logger.error("workflow gateway failed to start", { error: error.message, host, port })
      process.exit(1)
    })
}

function schedulePublicationEndpointRegistration(
  publication: WorkflowPublicationConfig | undefined,
  host: string,
  port: number,
  logger: CharioxLogger,
) {
  if (!publication) return
  let registering = false
  // This registration also refreshes the Cloud deployment health observation.
  // Keep it below Cloud's default two-minute stale-health threshold.
  const interval = setInterval(() => {
    if (registering) return
    registering = true
    void registerServedPublicationEndpoint(publication, host, port, logger)
      .finally(() => { registering = false })
  }, 60_000)
  interval.unref?.()
}

function schedulePublicationRuntimePump(
  publication: WorkflowPublicationConfig | undefined,
  logger: CharioxLogger,
) {
  if (!publication) return
  let pumping = false
  const rawPollMs = publication.poll_ms
  const pumpIntervalMs = typeof rawPollMs === "number" && Number.isFinite(rawPollMs)
    ? Math.min(Math.max(250, rawPollMs), 60_000)
    : 500
  const interval = setInterval(() => {
    if (pumping) return
    pumping = true
    const client = new LocalIpcClient(publication.kernel_endpoint ?? defaultKernelEndpoint())
    void pumpPublicationRuntime(client, publication)
      .catch((error) => {
        logger.debug("workflow gateway runtime pump failed", {
          error: error instanceof Error ? error.message : String(error),
          publication_id: publication.publication_id,
          runtime_session_id: publication.session_id,
        })
      })
      .finally(() => {
        pumping = false
        void client.close().catch(() => { /* Teardown after runtime pump tick. */ })
      })
  }, pumpIntervalMs)
  interval.unref?.()
}

async function registerServedPublicationEndpoint(
  publication: WorkflowPublicationConfig | undefined,
  host: string,
  port: number,
  logger: CharioxLogger,
) {
  if (!publication) return
  const sessionId = publication.session_id
  if (!sessionId || !publication.publication_id) return
  if (!publicationTakesRequests(publication)) return
  const localUrl = servedLocalUrl(publication, host, port)
  const client = new LocalIpcClient(publication.kernel_endpoint ?? defaultKernelEndpoint())
  try {
    const response = await client.send<Record<string, unknown>>(
      registerWorkflowPublicationEndpointRequest(sessionId, publication.publication_id, localUrl, {
        runtimeSessionId: publication.session_id,
      }),
    )
    const registered = response.WorkflowPublicationEndpointRegistered as {
      open_url?: string
      access?: string
      expires_at_ms?: number | null
    } | undefined
    logger.info("registered workflow publication endpoint", {
      publication_id: publication.publication_id,
      local_url: localUrl,
      open_url: registered?.open_url ?? localUrl,
      access: registered?.access ?? "local",
      expires_at_ms: registered?.expires_at_ms ?? null,
    })
    const access = registered?.access ?? "local"
    const openUrl = registered?.open_url ?? localUrl
    const ingress = publicationCloudBackendIngress({
      cloudDeploymentId: process.env.CHARIOX_PUBLICATION_CLOUD_DEPLOYMENT_ID,
      cloudRunnerKey: process.env.CHARIOX_PUBLICATION_CLOUD_RUNNER_KEY,
      access,
    })
    if (ingress.kind === "hosted_container") {
      logger.info("skipping local-runtime Cloud backend registration for hosted publication container", {
        publication_id: publication.publication_id,
        local_url: localUrl,
        open_url: openUrl,
        access,
      })
      return
    }
    if (ingress.kind === "unavailable") {
      logger.warn("Cloud publication deployment backend is unavailable", {
        publication_id: publication.publication_id,
        local_url: localUrl,
        open_url: openUrl,
        access,
      })
      await registerCloudDeploymentBackendIfConfigured(publication, openUrl, logger, {
        status: "unavailable",
        lastError: ingress.lastError,
      })
      return
    }
    if (ingress.kind === "no_cloud_deployment") return
    const operationalStatus = publication.agent_app?.enabled
      ? undefined
      : await readConnectedPublicationOperationalStatus(client, publication)
    await registerCloudDeploymentBackendIfConfigured(publication, openUrl, logger, { operationalStatus })
  } catch (error) {
    logger.warn("failed to register workflow publication endpoint", {
      publication_id: publication.publication_id,
      local_url: localUrl,
      error: error instanceof Error ? error.message : String(error),
    })
  } finally {
    await client.close().catch(() => {})
  }
}

async function registerCloudDeploymentBackendIfConfigured(
  publication: WorkflowPublicationConfig,
  localUrl: string,
  logger: CharioxLogger,
  options: { status?: "ready" | "unavailable" | "failed"; lastError?: string | null; operationalStatus?: unknown } = {},
) {
  const deploymentId = process.env.CHARIOX_PUBLICATION_CLOUD_DEPLOYMENT_ID?.trim()
  if (!deploymentId) return
  try {
    const registered = await registerCloudPublicationDeploymentBackend({
      deploymentId,
      publication,
      localUrl,
      ...options,
    })
    if (registered) {
      logger.info("registered Cloud publication deployment backend", {
        publication_id: publication.publication_id,
        deployment_id: deploymentId,
        local_url: localUrl,
        status: options.status ?? "ready",
      })
    } else {
      logger.warn("Cloud publication deployment backend registration skipped; Cloud profile is missing", {
        publication_id: publication.publication_id,
        deployment_id: deploymentId,
      })
    }
  } catch (error) {
    logger.warn("failed to register Cloud publication deployment backend", {
      publication_id: publication.publication_id,
      deployment_id: deploymentId,
      local_url: localUrl,
      error: error instanceof Error ? error.message : String(error),
    })
  }
}

function servedLocalUrl(publication: WorkflowPublicationConfig, host: string, port: number) {
  const scheme = publication.tls?.enabled === false || !publication.tls ? "http" : "https"
  const hostname = host === "0.0.0.0" || host === "::" ? "127.0.0.1" : host
  const bracketed = hostname.includes(":") && !hostname.startsWith("[") ? `[${hostname}]` : hostname
  return `${scheme}://${bracketed}:${port}/`
}

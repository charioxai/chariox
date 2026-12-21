// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { CreateWorkflowPublicationOptions } from "@chariox/kernel-transport/workflow-requests"

type PublicationType = "human_http" | "schedule_only" | "event_based"
type HumanHttpMethod = "GET" | "POST" | "GET_POST"
type HumanHttpParser = "path_template" | "json" | "query_params" | "webhook"

export function publicationOptions(input: {
  readonly type: PublicationType
  readonly queueRef: string
  readonly alias: string
  readonly route: string
  readonly humanMethod: HumanHttpMethod
  readonly humanParser: HumanHttpParser
  readonly humanMode: "sync" | "async"
  readonly inputSchema: unknown | null
  readonly traceExposure: unknown | null
  readonly syncTimeoutMs: number | null
  readonly pollMs: number | null
}): CreateWorkflowPublicationOptions {
  const common = {
    alias: input.alias,
    queueRef: input.queueRef,
    kind: "ingress",
    inputSchema: input.inputSchema,
    traceExposure: input.traceExposure,
    syncTimeoutMs: input.syncTimeoutMs,
    pollMs: input.pollMs,
  }
  if (input.type === "human_http") {
    return {
      ...common,
      route: input.route,
      methods: humanHttpMethods(input.humanMethod),
      transport: { kind: "human_http" },
      parser: humanHttpParser(input.humanParser, input.route),
      mode: input.humanMode,
    }
  }
  if (input.type === "schedule_only") {
    return {
      alias: input.alias,
      queueRef: input.queueRef,
      kind: "schedule_only",
      inputSchema: null,
      traceExposure: input.traceExposure,
      syncTimeoutMs: null,
      pollMs: null,
      transport: null,
    }
  }
  if (input.type === "event_based") {
    return {
      alias: input.alias,
      queueRef: input.queueRef,
      kind: "event_based",
      inputSchema: null,
      traceExposure: input.traceExposure,
      syncTimeoutMs: null,
      pollMs: null,
      transport: null,
    }
  }
  const unsupportedType: never = input.type
  throw new Error(`unsupported publication type: ${String(unsupportedType)}`)
}

export function defaultPublicationName(
  workflow: { readonly id: string; readonly alias?: string | null },
  endpoint: { readonly id: string; readonly alias?: string | null } | null,
  queueRef: string,
  type: PublicationType,
): string {
  return normalizePublicationName([
    workflow.alias?.trim() || workflow.id,
    endpoint ? endpoint.alias?.trim() || endpoint.id : "endpoint",
    queueRef || "default",
    publicationTypeShortName(type),
  ].join("-"))
}

function publicationTypeShortName(type: PublicationType): string {
  if (type === "schedule_only") return "schedule"
  if (type === "event_based") return "events"
  return type.replace(/_/g, "-")
}

// Cut to 60 characters before trimming the separators, so a cut at a
// separator does not leave one at the end.
export function normalizePublicationName(value: string): string {
  return value
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9._-]+/g, "-")
    .slice(0, 60)
    .replace(/^[-._]+|[-._]+$/g, "") || "publication"
}

function humanHttpMethods(method: HumanHttpMethod): readonly string[] {
  if (method === "GET_POST") return ["GET", "POST"]
  return [method]
}

function humanHttpParser(parser: HumanHttpParser, route: string): unknown {
  if (parser === "path_template") {
    return { kind: "path_template", template: routePromptTemplate(route) }
  }
  return { kind: parser }
}

function routePromptTemplate(route: string): string {
  const normalized = route.trim() || "/"
  if (normalized.includes("*")) return normalized.replace("*", ":prompt")
  if (normalized.includes(":prompt")) return normalized
  return `${normalized.replace(/\/$/, "")}/:prompt`
}

export function parsePublicationAdvanced(input: {
  readonly inputSchemaText: string
  readonly traceExposureText: string
  readonly syncTimeoutMs: string
  readonly pollMs: string
}): {
  readonly ok: true
  readonly inputSchema: unknown | null
  readonly traceExposure: unknown | null
  readonly syncTimeoutMs: number | null
  readonly pollMs: number | null
} | { readonly ok: false; readonly message: string } {
  const inputSchema = parseOptionalJson(input.inputSchemaText, "Input schema")
  if (!inputSchema.ok) return inputSchema
  const traceExposure = parseOptionalJson(input.traceExposureText, "Trace exposure")
  if (!traceExposure.ok) return traceExposure
  const syncTimeoutMs = parseOptionalNumber(input.syncTimeoutMs, "Timeout")
  if (!syncTimeoutMs.ok) return syncTimeoutMs
  const pollMs = parseOptionalNumber(input.pollMs, "Poll")
  if (!pollMs.ok) return pollMs
  return {
    ok: true,
    inputSchema: inputSchema.value,
    traceExposure: traceExposure.value,
    syncTimeoutMs: syncTimeoutMs.value,
    pollMs: pollMs.value,
  }
}

function parseOptionalJson(text: string, label: string): { readonly ok: true; readonly value: unknown | null } | { readonly ok: false; readonly message: string } {
  const trimmed = text.trim()
  if (!trimmed) return { ok: true, value: null }
  try {
    return { ok: true, value: JSON.parse(trimmed) }
  } catch (error) {
    return { ok: false, message: `${label} must be valid JSON: ${error instanceof Error ? error.message : String(error)}` }
  }
}

function parseOptionalNumber(text: string, label: string): { readonly ok: true; readonly value: number | null } | { readonly ok: false; readonly message: string } {
  const trimmed = text.trim()
  if (!trimmed) return { ok: true, value: null }
  const value = Number.parseInt(trimmed, 10)
  if (!Number.isFinite(value) || value <= 0) {
    return { ok: false, message: `${label} must be a positive integer` }
  }
  return { ok: true, value }
}

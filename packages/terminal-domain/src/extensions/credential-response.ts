// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  CharioxCredentialConfig,
  CharioxCredentialInjection,
  CharioxCredentialSource,
} from "@chariox/kernel-transport/extension-requests"

export function credentialsFromResponse(response: Record<string, unknown>): readonly CharioxCredentialConfig[] {
  const payload = recordField(response, "CredentialsListed")
  const credentials = objectArrayField(payload, "credentials", "credential list")
  if (credentials.some((credential) => !validCredentialConfig(credential))) {
    throw new Error("machine returned malformed credential list response")
  }
  return credentials as CharioxCredentialConfig[]
}

function recordField(record: unknown, key: string): Record<string, unknown> {
  if (!record || typeof record !== "object" || Array.isArray(record)) {
    return {}
  }
  const value = (record as Record<string, unknown>)[key]
  return value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {}
}

function objectArrayField(record: Record<string, unknown>, key: string, label: string): Record<string, unknown>[] {
  const value = record[key]
  if (!Array.isArray(value) || value.some((item) => !item || typeof item !== "object" || Array.isArray(item))) {
    throw new Error(`machine returned malformed ${label} response`)
  }
  return value as Record<string, unknown>[]
}

function validCredentialConfig(value: unknown): value is CharioxCredentialConfig {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return false
  }
  const record = value as Record<string, unknown>
  return nonEmptyString(record.id)
    && optionalString(record.description)
    && validCredentialSource(record.source)
    && optionalStringArray(record.allowed_hosts)
    && optionalStringArray(record.allowed_uses)
    && validCredentialInjection(record.injection)
    && optionalMetadata(record.metadata)
}

function validCredentialSource(value: unknown): value is CharioxCredentialSource {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return false
  }
  const record = value as Record<string, unknown>
  if (record.type === "vault") {
    return nonEmptyString(record.key)
  }
  if (record.type === "env") {
    return nonEmptyString(record.name)
  }
  if (record.type === "file") {
    return nonEmptyString(record.path)
  }
  return false
}

function validCredentialInjection(value: unknown): value is CharioxCredentialInjection {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return false
  }
  const record = value as Record<string, unknown>
  if (record.kind === "header") {
    return nonEmptyString(record.name) && typeof record.value === "string"
  }
  if (record.kind === "query") {
    return nonEmptyString(record.name)
  }
  if (record.kind === "basic") {
    return record.username === undefined || record.username === null || typeof record.username === "string"
  }
  if (record.kind === "hmac") {
    return nonEmptyString(record.timestamp_header) && nonEmptyString(record.signature_header)
  }
  // Provider-account credentials (kernel #425) are injected by the provider launch.
  return record.kind === "pty" || record.kind === "browser" || record.kind === "computer" || record.kind === "provider"
}

function optionalMetadata(value: unknown): boolean {
  return value === undefined || value === null || (typeof value === "object" && !Array.isArray(value))
}

function optionalString(value: unknown): boolean {
  return value === undefined || value === null || typeof value === "string"
}

function optionalStringArray(value: unknown): boolean {
  return value === undefined || value === null || (Array.isArray(value) && value.every((item) => typeof item === "string"))
}

function nonEmptyString(value: unknown): value is string {
  return typeof value === "string" && value.trim().length > 0
}

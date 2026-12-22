export const browserImportConsentMinimumProtocolVersion = 317
export const browserImportSourceMinimumProtocolVersion = 317
export const browserImportDeliveryMinimumProtocolVersion = 321

export type BrowserImportDomainResult = {domain:string; status:"imported"|"no_cookies"; cookie_count:number}
export type BrowserImportDeliveryResponse = {BrowserImportDelivered:{results:BrowserImportDomainResult[]}}

export type BrowserImportSelection = {
  session_id: string
  attachment_id: string
  environment_id: string
  runtime_generation: number
  tab_id: string
  document_revision: number
  source_store_id: string
  domains: string[]
  partition_sites: string[]
  overwrite: boolean
}

export type BrowserImportConsentResponse = {
  BrowserImportConsent: { request_id: string; status: "prepared" | "approved" | "cancelled" | "source_claimed" | "source_authorized" }
}

function requireNonEmptyString(value: unknown, field: string): string {
  if (typeof value !== "string" || value.trim() === "") {
    throw new Error(`browser import ${field} must be a non-empty string`)
  }
  return value
}

function requireStringArray(value: unknown, field: string): string[] {
  if (!Array.isArray(value) || !value.every((entry) => typeof entry === "string" && entry.trim() !== "")) {
    throw new Error(`browser import ${field} must be an array of non-empty strings`)
  }
  return [...value]
}

function requireNonNegativeInt(value: unknown, field: string): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
    throw new Error(`browser import ${field} must be a non-negative integer`)
  }
  return value
}

// Never spread an input object here: a source adapter may also hold cookie values.
function consentMetadata(selection: BrowserImportSelection): BrowserImportSelection {
  if (!selection || typeof selection !== "object" || Array.isArray(selection)) {
    throw new Error("browser import selection is required")
  }
  if (typeof selection.overwrite !== "boolean") {
    throw new Error("browser import overwrite must be a boolean")
  }
  return {
    session_id: requireNonEmptyString(selection.session_id, "session_id"),
    attachment_id: requireNonEmptyString(selection.attachment_id, "attachment_id"),
    environment_id: requireNonEmptyString(selection.environment_id, "environment_id"),
    runtime_generation: requireNonNegativeInt(selection.runtime_generation, "runtime_generation"),
    tab_id: requireNonEmptyString(selection.tab_id, "tab_id"),
    document_revision: requireNonNegativeInt(selection.document_revision, "document_revision"),
    source_store_id: requireNonEmptyString(selection.source_store_id, "source_store_id"),
    domains: requireStringArray(selection.domains, "domains"),
    partition_sites: requireStringArray(selection.partition_sites, "partition_sites"),
    overwrite: selection.overwrite,
  }
}

export function prepareBrowserImportRequest(selection: BrowserImportSelection) {
  return { PrepareBrowserImport: { selection: consentMetadata(selection) } }
}

export function approveBrowserImportRequest(requestId: string, selection: BrowserImportSelection) {
  return { ApproveBrowserImport: { request_id: requireNonEmptyString(requestId, "request_id"), selection: consentMetadata(selection) } }
}

export function cancelBrowserImportRequest(sessionId: string, attachmentId: string, requestId: string) {
  return {
    CancelBrowserImport: {
      session_id: requireNonEmptyString(sessionId, "session_id"),
      attachment_id: requireNonEmptyString(attachmentId, "attachment_id"),
      request_id: requireNonEmptyString(requestId, "request_id"),
    },
  }
}

export function claimBrowserImportSourceRequest(requestId: string, selection: BrowserImportSelection) {
  return { ClaimBrowserImportSource: { request_id: requireNonEmptyString(requestId, "request_id"), selection: consentMetadata(selection) } }
}

export function authorizeBrowserImportSourceRequest(requestId: string, selection: BrowserImportSelection) {
  return { AuthorizeBrowserImportSource: { request_id: requireNonEmptyString(requestId, "request_id"), selection: consentMetadata(selection) } }
}

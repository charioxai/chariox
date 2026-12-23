import type { WorkflowPublicationConfig } from "./publication-types.js"

export const DEFAULT_PUBLICATION_WAIT_TIMEOUT_MS = 300_000

export function publicationWaitTimeoutMs(publication: WorkflowPublicationConfig) {
  const configured = publication.sync_timeout_ms
  return typeof configured === "number" && Number.isFinite(configured) && configured > 0
    ? configured
    : DEFAULT_PUBLICATION_WAIT_TIMEOUT_MS
}

import type { SessionHistoryPromptAttachment } from "./kernel-types.js"

export function cloneSessionHistoryPromptAttachments<T extends SessionHistoryPromptAttachment>(
  attachments: readonly T[],
): T[] {
  return attachments.map((attachment) => ({ ...attachment }))
}

export function mergeSessionHistoryPromptAttachments<T extends SessionHistoryPromptAttachment>(
  existing: readonly T[] | null | undefined,
  incoming: readonly T[] | null | undefined,
): T[] {
  const incomingAttachments = incoming ?? []
  if (!existing?.length) {
    return cloneSessionHistoryPromptAttachments(incomingAttachments)
  }
  if (!incomingAttachments.length) {
    return cloneSessionHistoryPromptAttachments(existing)
  }
  const existingByUrl = sessionHistoryPromptAttachmentsByUrl(existing)
  const incomingByUrl = sessionHistoryPromptAttachmentsByUrl(incomingAttachments)
  const sharedUrls = [...incomingByUrl.keys()].filter((url) => existingByUrl.has(url))
  if (sharedUrls.length === 0) {
    return cloneSessionHistoryPromptAttachments(
      sessionHistoryPromptAttachmentSetScore(incomingAttachments) > sessionHistoryPromptAttachmentSetScore(existing)
        ? incomingAttachments
        : existing,
    )
  }
  const base = existing.length >= incomingAttachments.length ? existing : incomingAttachments
  const baseByUrl = base === existing ? existingByUrl : incomingByUrl
  const alternateByUrl = base === existing ? incomingByUrl : existingByUrl
  const merged: T[] = []
  const mergedUrls = new Set<string>()
  for (const attachment of base) {
    if (mergedUrls.has(attachment.url)) {
      continue
    }
    mergedUrls.add(attachment.url)
    const primary = baseByUrl.get(attachment.url) ?? attachment
    const alternate = alternateByUrl.get(attachment.url)
    merged.push({ ...(alternate ? richerSessionHistoryPromptAttachment(primary, alternate) : primary) })
  }
  for (const attachment of base === existing ? incomingAttachments : existing) {
    if (!mergedUrls.has(attachment.url)) {
      mergedUrls.add(attachment.url)
      const secondary = alternateByUrl.get(attachment.url) ?? attachment
      merged.push({ ...secondary })
    }
  }
  return merged
}

function sessionHistoryPromptAttachmentsByUrl<T extends SessionHistoryPromptAttachment>(
  attachments: readonly T[],
): Map<string, T> {
  const byUrl = new Map<string, T>()
  for (const attachment of attachments) {
    const existing = byUrl.get(attachment.url)
    byUrl.set(attachment.url, existing ? richerSessionHistoryPromptAttachment(existing, attachment) : attachment)
  }
  return byUrl
}

function richerSessionHistoryPromptAttachment<T extends SessionHistoryPromptAttachment>(
  left: T,
  right: T,
): T {
  const richer = sessionHistoryPromptAttachmentScore(right) > sessionHistoryPromptAttachmentScore(left) ? right : left
  const size = richer.size_bytes ?? left.size_bytes ?? right.size_bytes
  return size === undefined ? richer : { ...richer, size_bytes: size }
}

function sessionHistoryPromptAttachmentSetScore<T extends SessionHistoryPromptAttachment>(
  attachments: readonly T[],
): number {
  return attachments.reduce((sum, attachment) => sum + sessionHistoryPromptAttachmentScore(attachment), 0)
}

function sessionHistoryPromptAttachmentScore(attachment: SessionHistoryPromptAttachment): number {
  const previewScore = attachment.preview_url ? 10 : 0
  const nameScore = attachment.filename && attachment.filename !== "attachment" ? 1 : 0
  return 100 + previewScore + nameScore
}

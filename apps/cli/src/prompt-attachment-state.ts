import type { PromptAttachmentKind } from "./prompt-attachments.js"

type PromptAttachmentTokenKind = "image" | "pdf" | "file"

export type PendingPromptAttachment = {
  id: string
  url: string
  mime: string
  filename: string
  kind: PromptAttachmentKind
  token: string
}

export type StoredPromptAttachment = Omit<PendingPromptAttachment, "token">

export function nextPromptAttachmentToken(
  attachments: readonly (Pick<PendingPromptAttachment, "kind"> & { token?: string })[],
  kind: PromptAttachmentKind,
): string {
  const label = promptAttachmentTokenKind(kind)
  const usedTokens = new Set(
    attachments
      .map((file) => file.token)
      .filter((token): token is string => typeof token === "string" && token.length > 0),
  )
  let index = attachments.filter((file) => promptAttachmentTokenKind(file.kind) === label).length + 1
  while (usedTokens.has(`[${label} ${index}]`)) {
    index += 1
  }
  return `[${label} ${index}]`
}

export function filterPendingPromptAttachmentsForText(
  attachments: readonly PendingPromptAttachment[],
  value: string,
): PendingPromptAttachment[] {
  return attachments.filter((file) => value.includes(file.token))
}

export function addPendingPromptAttachments(
  current: readonly PendingPromptAttachment[],
  files: readonly StoredPromptAttachment[],
): {
  nextAttachments: PendingPromptAttachment[]
  addedAttachments: PendingPromptAttachment[]
} {
  const existing = new Set(current.map((file) => file.url))
  const nextFiles: StoredPromptAttachment[] = []
  for (const file of files) {
    if (existing.has(file.url)) {
      continue
    }
    existing.add(file.url)
    nextFiles.push(file)
  }
  if (nextFiles.length === 0) {
    return {
      nextAttachments: [...current],
      addedAttachments: [],
    }
  }
  const usedTokens = new Set(current.map((file) => file.token))
  const counts = {
    image: current.filter((file) => promptAttachmentTokenKind(file.kind) === "image").length,
    pdf: current.filter((file) => promptAttachmentTokenKind(file.kind) === "pdf").length,
    file: current.filter((file) => promptAttachmentTokenKind(file.kind) === "file").length,
  }
  const addedAttachments = nextFiles.map((file) => {
    const kind = promptAttachmentTokenKind(file.kind)
    counts[kind] += 1
    while (usedTokens.has(`[${kind} ${counts[kind]}]`)) {
      counts[kind] += 1
    }
    const token = `[${kind} ${counts[kind]}]`
    usedTokens.add(token)
    return { ...file, token }
  })
  return {
    nextAttachments: [...current, ...addedAttachments],
    addedAttachments,
  }
}

function promptAttachmentTokenKind(kind: PromptAttachmentKind): PromptAttachmentTokenKind {
  return kind === "image" ? "image" : kind === "pdf" ? "pdf" : "file"
}

export function removePendingPromptAttachmentToken(options: {
  attachments: readonly PendingPromptAttachment[]
  text: string
  token: string
}): {
  nextAttachments: PendingPromptAttachment[]
  nextText: string
  cursorOffset: number | null
  tokenFound: boolean
} {
  const nextAttachments = options.attachments.filter((file) => file.token !== options.token)
  if (!options.token) {
    return {
      nextAttachments,
      nextText: options.text,
      cursorOffset: null,
      tokenFound: false,
    }
  }
  const index = options.text.indexOf(options.token)
  if (index === -1) {
    return {
      nextAttachments,
      nextText: options.text,
      cursorOffset: null,
      tokenFound: false,
    }
  }
  let start = index
  let end = index + options.token.length
  if (start > 0 && options.text[start - 1] === " " && (end === options.text.length || options.text[end] === " " || options.text[end] === "\n")) {
    start -= 1
  } else if (end < options.text.length && options.text[end] === " ") {
    end += 1
  }
  return {
    nextAttachments,
    nextText: `${options.text.slice(0, start)}${options.text.slice(end)}`,
    cursorOffset: start,
    tokenFound: true,
  }
}

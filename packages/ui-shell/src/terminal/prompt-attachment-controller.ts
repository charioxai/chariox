// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { originalScreenshot, originalImage, ScreenshotVersions, type ScreenshotVersion } from "../screenshot/editor/version.js"
import { noteFile, noteMime, readNote, sanitizeExternalFileName, type PromptNote } from "@chariox/terminal-domain"
import type { PromptAttachmentPart } from "@chariox/kernel-transport/kernel-requests"
import { createTerminalPromptAttachmentSourceUrl } from "./prompt-attachment-source.js"
import type {
  TerminalPromptAttachment,
  TerminalPromptAttachmentKind,
  TerminalPromptAttachmentView,
} from "./prompt-attachment-state.js"
import type { TerminalPromptState } from "./prompt-state.js"

type TerminalPromptAttachmentPhase = "ready" | "pending" | "failed"

type TerminalPromptAttachmentProgressView = {
  readonly loading: boolean
  readonly label: string
}

type TerminalPromptAttachmentRenderView = {
  readonly id: string
  readonly filename: string
  readonly size: number
  readonly kind: TerminalPromptAttachmentKind
  readonly previewUrl: string | null
  readonly status: TerminalPromptAttachment["status"]
  readonly progress: number
  readonly error: string | null
  readonly captureVersion?: number
}

type TerminalPromptAttachmentSyncOptions = { readonly attachmentRemoved?: boolean }

export type TerminalPromptAttachmentControllerDeps = {
  readonly state: () => TerminalPromptState
  readonly createId: () => string
  readonly createObjectUrl: (file: File) => string
  readonly revokeObjectUrl: (url: string) => void
  readonly readDataUrl?: (file: File, onProgress: (progress: number) => void) => Promise<string>
  readonly sync: (options?: TerminalPromptAttachmentSyncOptions) => void
  readonly setStatus: (message: string, phase: TerminalPromptAttachmentPhase) => void
  readonly screenshotEditor?: (version: ScreenshotVersion, check: () => void, apply: (version: ScreenshotVersion) => Promise<void>) => Promise<void>
  readonly screenshotScope?: () => string
  readonly screenshotClient?: () => unknown
}

export class TerminalPromptAttachmentController {
  private readonly screenshotVersions = new ScreenshotVersions()
  private screenshotEpoch = 0
  private screenshotBinding: { scope: string | undefined; client: unknown; state: TerminalPromptState } | undefined
  private readonly readDataUrl: (file: File, onProgress: (progress: number) => void) => Promise<string>

  constructor(private readonly deps: TerminalPromptAttachmentControllerDeps) {
    this.readDataUrl = deps.readDataUrl ?? readTerminalPromptAttachmentDataUrl
  }

  async attachFiles(files: FileList | readonly File[], sourceUrl?: string, check?: () => void): Promise<void> {
    await this.intakeFiles(files, sourceUrl, check)
  }

  private async intakeFiles(files: FileList | readonly File[], sourceUrl?: string, check?: () => void): Promise<string[]> {
    check?.()
    const nextFiles = Array.from(files).filter((file) => file.size >= 0)
    if (nextFiles.length === 0) {
      return []
    }
    const attachments = nextFiles.map((file) => this.createAttachment(file, sourceUrl))
    const state = this.state()
    state.attachments = [...state.attachments, ...attachments]
    this.deps.sync()
    this.deps.setStatus(`attaching ${attachments.length} file${attachments.length === 1 ? "" : "s"}`, "pending")
    await Promise.all(attachments.map((attachment, index) => this.readAttachment(nextFiles[index]!, attachment)))
    try { check?.() } catch (error) {
      for (const attachment of attachments) {
        if (this.state().attachments.includes(attachment)) this.remove(attachment.id)
        else if (attachment.previewUrl) { this.deps.revokeObjectUrl(attachment.previewUrl); state.attachmentObjectUrls.delete(attachment.previewUrl) }
      }
      throw error
    }
    const batchIds = new Set(attachments.map((attachment) => attachment.id))
    const remaining = this.state().attachments.filter((attachment) => batchIds.has(attachment.id))
    const failed = remaining.filter((attachment) => attachment.status === "error")
    this.deps.sync()
    if (remaining.length === 0) {
      this.deps.setStatus(`attachment${attachments.length === 1 ? "" : "s"} removed`, "ready")
      return []
    }
    this.deps.setStatus(
      failed.length
        ? `${failed.length} attachment${failed.length === 1 ? "" : "s"} failed`
        : `attached ${remaining.length} file${remaining.length === 1 ? "" : "s"}`,
      failed.length ? "failed" : "ready",
    )
    return remaining.map(attachment => attachment.id)
  }

  private screenshotCheck(extra: () => void): () => void {
    const state=this.state(),epoch=this.screenshotEpoch,scope=this.deps.screenshotScope?.(),client=this.deps.screenshotClient?.()
    return () => {
      extra()
      if(state!==this.state()||epoch!==this.screenshotEpoch||scope!==this.deps.screenshotScope?.()||client!==this.deps.screenshotClient?.())throw new Error("Screenshot prompt target changed")
    }
  }

  /** The capture goes straight into the prompt as a chip; clicking the chip opens the editor. */
  async attachScreenshot(file: File, sourceUrl: string, extra: () => void = () => {}): Promise<boolean> {
    if(!this.deps.screenshotEditor){await this.attachFiles([file],sourceUrl,extra);return true}
    const check=this.screenshotCheck(extra),original=originalScreenshot(file,sourceUrl)
    const ids=await this.intakeFiles([file],sourceUrl,check)
    const id=ids[0]
    if (!id) return false
    if (this.state().attachments.find(attachment => attachment.id === id)?.status !== "ready") {
      this.remove(id); throw new Error("Screenshot could not be attached")
    }
    this.screenshotVersions.put(id,original);this.deps.sync()
    return true
  }

  async editScreenshot(id: string): Promise<void> {
    const state=this.state(),editor=this.deps.screenshotEditor
    let attachment=state.attachments.find(value=>value.id===id)
    if(!editor||attachment?.status!=="ready"||attachment.kind!=="image"||!attachment.contentsBase64)return
    let version=this.screenshotVersions.get(id)
    if(!version){
      const bytes=Uint8Array.from(atob(attachment.contentsBase64),c=>c.charCodeAt(0))
      version=originalImage(new File([bytes],attachment.filename,{type:attachment.mime}),attachment.sourceUrl)
      this.screenshotVersions.put(id,version)
    }
    const ownerCheck=this.screenshotCheck(()=>{})
    const check=()=>{
      ownerCheck()
      if(!this.state().attachments.includes(attachment!))throw new Error("Screenshot attachment changed")
      if(this.screenshotVersions.get(id)!==version)throw new Error("Screenshot prompt target changed")
    }
    await editor(version,check,async edited=>{
      check()
      if(edited.original!==version!.original)throw new Error("Screenshot original changed")
      const prepared=this.createAttachment(edited.file,edited.sourceUrl),updated={...prepared,id}
      try {
        await this.readAttachment(edited.file,updated)
        check()
        if(updated.status!=="ready")throw new Error("Edited image could not be attached")
      } catch(error){
        if(updated.previewUrl){this.deps.revokeObjectUrl(updated.previewUrl);state.attachmentObjectUrls.delete(updated.previewUrl)}
        throw error
      }
      const old=attachment!
      state.attachments=state.attachments.map(value=>value===old?updated:value)
      if(old.previewUrl){this.deps.revokeObjectUrl(old.previewUrl);state.attachmentObjectUrls.delete(old.previewUrl)}
      attachment=updated;version=edited
      this.screenshotVersions.put(id,edited);this.deps.sync()
    })
  }

  /** Notes are ordinary inline attachments; the chip is the note. */
  async attachNote(note: PromptNote): Promise<string> {
    const id = (await this.intakeFiles([noteFile(note)]))[0]
    if (!id) throw new Error("Note could not be attached")
    return id
  }

  noteFor(id: string): PromptNote | null {
    const attachment = this.state().attachments.find(value => value.id === id)
    return attachment?.kind === "note" ? readNote(attachment.contentsBase64) : null
  }

  /** Editing a note replaces its attachment in place, keeping its chip position. */
  async replaceNote(id: string, note: PromptNote): Promise<void> {
    const state = this.state(), old = state.attachments.find(value => value.id === id)
    if (!old || old.kind !== "note") throw new Error("Note is no longer attached")
    const file = noteFile(note), updated = { ...this.createAttachment(file), id }
    await this.readAttachment(file, updated)
    if (updated.status !== "ready") throw new Error("Note could not be updated")
    if (!this.state().attachments.includes(old)) throw new Error("Note is no longer attached")
    state.attachments = state.attachments.map(value => value === old ? updated : value)
    this.deps.sync()
  }

  discardScreenshotVersions(): void {++this.screenshotEpoch;this.screenshotVersions.clear()}
  screenshotVersion(id: string): number | null {this.state();return this.screenshotVersions.get(id)?.version??null}

  remove(id: string): void {
    this.screenshotVersions.remove(id)
    const state = this.state()
    const removed = state.attachments.find((attachment) => attachment.id === id)
    if (!removed) {
      return
    }
    if (removed?.previewUrl) {
      this.deps.revokeObjectUrl(removed.previewUrl)
      state.attachmentObjectUrls.delete(removed.previewUrl)
    }
    state.attachments = state.attachments.filter((attachment) => attachment.id !== id)
    this.deps.sync({ attachmentRemoved: true })
    this.reportAfterRemoval(state.attachments, 1)
  }

  clear(options: { readonly revokeObjectUrls?: boolean } = {}): void {
    this.discardScreenshotVersions()
    const state = this.state()
    if (options.revokeObjectUrls !== false) {
      for (const attachment of state.attachments) {
        if (attachment.previewUrl) {
          this.deps.revokeObjectUrl(attachment.previewUrl)
          state.attachmentObjectUrls.delete(attachment.previewUrl)
        }
      }
    }
    state.attachments = []
    this.deps.sync()
  }

  payloads(): PromptAttachmentPart[] {
    return this.state().attachments
      .filter((attachment) => attachment.status === "ready" && attachment.contentsBase64 !== null)
      .map((attachment) => ({
        url: attachment.sourceUrl,
        mime: attachment.mime,
        filename: attachment.filename,
        contents_base64: attachment.contentsBase64 ?? "",
      }))
  }

  views(): TerminalPromptAttachmentView[] {
    return this.state().attachments
      .filter((attachment) => attachment.status === "ready")
      .map((attachment) => ({
        id: attachment.id,
        filename: attachment.filename,
        mime: attachment.mime,
        size: attachment.size,
        kind: attachment.kind,
        previewUrl: attachment.previewUrl,
      }))
  }

  progressView(): TerminalPromptAttachmentProgressView {
    const active = this.state().attachments.filter((attachment) => attachment.status === "loading")
    const average = active.length
      ? active.reduce((sum, attachment) => sum + attachment.progress, 0) / active.length
      : 0
    return {
      loading: active.length > 0,
      label: active.length ? `attaching ${Math.max(1, Math.round(average * 100))}%` : "attaching",
    }
  }

  renderViews(): TerminalPromptAttachmentRenderView[] {
    return this.state().attachments.map((attachment) => ({
      id: attachment.id,
      filename: attachment.filename,
      size: attachment.size,
      kind: attachment.kind,
      previewUrl: attachment.previewUrl,
      status: attachment.status,
      progress: attachment.progress,
      error: attachment.error,
      ...(this.screenshotVersions.get(attachment.id) ? { captureVersion: this.screenshotVersions.get(attachment.id)!.version } : {}),
    }))
  }

  private createAttachment(file: File, sourceUrl?: string): TerminalPromptAttachment {
    const kind = terminalPromptAttachmentKind(file)
    const previewUrl = kind === "image" ? this.deps.createObjectUrl(file) : null
    if (previewUrl) {
      this.state().attachmentObjectUrls.add(previewUrl)
    }
    const id = this.deps.createId()
    const filename = sanitizeExternalFileName(file.name) ?? "attachment"
    return {
      id,
      filename,
      mime: file.type || "application/octet-stream",
      size: file.size,
      kind,
      previewUrl,
      sourceUrl: sourceUrl ?? createTerminalPromptAttachmentSourceUrl(id, filename),
      contentsBase64: null,
      status: "loading",
      progress: 0.02,
      error: null,
    }
  }

  private async readAttachment(file: File, attachment: TerminalPromptAttachment): Promise<void> {
    try {
      const result = await this.readDataUrl(file, (progress) => {
        attachment.progress = Math.min(0.98, Math.max(0.02, progress))
        this.deps.sync()
      })
      attachment.contentsBase64 = terminalPromptAttachmentDataUrlPayload(result)
      attachment.status = "ready"
      attachment.progress = 1
    } catch (error) {
      attachment.status = "error"
      attachment.error = error instanceof Error ? error.message : "file read failed"
      attachment.progress = 1
    }
  }

  private state(): TerminalPromptState {
    const state=this.deps.state(),scope=this.deps.screenshotScope?.(),client=this.deps.screenshotClient?.()
    if(this.screenshotBinding && (scope!==this.screenshotBinding.scope || client!==this.screenshotBinding.client || state!==this.screenshotBinding.state)) this.discardScreenshotVersions()
    this.screenshotBinding={scope,client,state}
    this.screenshotVersions.retain(state.attachments.map(attachment=>attachment.id))
    return state
  }

  private reportAfterRemoval(remaining: readonly TerminalPromptAttachment[], removedCount: number): void {
    const failed = remaining.filter((attachment) => attachment.status === "error")
    if (failed.length) {
      this.deps.setStatus(`${failed.length} attachment${failed.length === 1 ? "" : "s"} failed`, "failed")
      return
    }
    const loading = remaining.filter((attachment) => attachment.status === "loading")
    if (loading.length) {
      this.deps.setStatus(`attaching ${loading.length} file${loading.length === 1 ? "" : "s"}`, "pending")
      return
    }
    this.deps.setStatus(`attachment${removedCount === 1 ? "" : "s"} removed`, "ready")
  }
}

export function terminalPromptAttachmentKind(file: Pick<File, "name" | "type">): TerminalPromptAttachmentKind {
  const mime = file.type || ""
  const name = (sanitizeExternalFileName(file.name) ?? "").toLowerCase()
  if (mime === noteMime) {
    return "note"
  }
  if (mime.startsWith("image/")) {
    return "image"
  }
  if (mime === "application/pdf" || name.endsWith(".pdf")) {
    return "pdf"
  }
  if (mime.startsWith("text/") || /\.(c|cc|conf|cpp|css|csv|go|h|hpp|html|ini|java|js|json|jsx|log|md|mjs|py|rb|rs|scss|sh|sql|toml|ts|tsx|txt|xml|ya?ml|zsh)$/.test(name)) {
    return "text"
  }
  return "file"
}

export function terminalPromptAttachmentViewsFromPayloads(
  attachments: readonly PromptAttachmentPart[],
): TerminalPromptAttachmentView[] {
  return attachments.map((attachment, index) => {
    const filename = attachment.filename?.trim()
      || terminalPromptAttachmentFilenameFromUrl(attachment.url)
      || "attachment"
    const contentsBase64 = attachment.contents_base64?.trim() || null
    const kind = terminalPromptAttachmentKind({ name: filename, type: attachment.mime })
    return {
      id: attachment.url || `prompt-attachment:${index}`,
      filename,
      mime: attachment.mime,
      size: contentsBase64 ? terminalPromptAttachmentBase64Size(contentsBase64) : 0,
      kind,
      previewUrl: kind === "image" && contentsBase64
        ? `data:${attachment.mime};base64,${contentsBase64}`
        : null,
    }
  })
}

function terminalPromptAttachmentFilenameFromUrl(url: string): string | null {
  const value = url.split(/[?#]/, 1)[0]?.split("/").pop()?.trim()
  if (!value) {
    return null
  }
  try {
    return decodeURIComponent(value)
  } catch {
    return value
  }
}

function terminalPromptAttachmentBase64Size(value: string): number {
  const padding = value.endsWith("==") ? 2 : value.endsWith("=") ? 1 : 0
  return Math.max(0, Math.floor(value.length * 3 / 4) - padding)
}

export function terminalPromptAttachmentDataUrlPayload(result: string): string {
  return result.includes(",") ? result.slice(result.indexOf(",") + 1) : result
}

function readTerminalPromptAttachmentDataUrl(
  file: File,
  onProgress: (progress: number) => void,
): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onprogress = (event) => {
      if (event.lengthComputable && event.total > 0) {
        onProgress(event.loaded / event.total)
      }
    }
    reader.onerror = () => {
      reject(new Error(reader.error?.message ?? "file read failed"))
    }
    reader.onload = () => {
      resolve(typeof reader.result === "string" ? reader.result : "")
    }
    reader.readAsDataURL(file)
  })
}

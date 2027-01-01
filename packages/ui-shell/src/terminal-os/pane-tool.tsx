// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useContext, useMemo } from "react"
import type { ToolDisplay, ToolDisplayBlock } from "@chariox/tool-display"
import type { KernelId } from "@chariox/terminal-domain"
import { parseToolDisplay } from "@chariox/terminal-domain/dist/transcript/tool-display.js"
import { parseUnifiedDiff } from "../markdown/diff-view.js"
import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { PaneCode, PaneMarkdown } from "./pane-content.js"
import { PaneImage, WorkspaceImage } from "./pane-images.js"
import { ActivityRow, CallRow, useWorkspaceRelative } from "./pane-activity.js"
import { PaneMentionContext } from "./pane-references.js"
import { OpenPhoneContext } from "./pane-turn-info.js"
import { toolMember, type ActivityMember, type ActivityStatus } from "./activity-run.js"
import { toolCallHint, toolCallSummary, toolCallTitle, toolCallWords, waitEnding } from "./tool-call-title.js"

const RUNNING = new Set(["running", "pending", "in_progress", "inprogress", "started", "queued"])
const FAILED = new Set(["error", "failed", "declined", "denied", "rejected"])
const STOPPED = new Set(["cancelled", "canceled"])
const activityStatus = (status: unknown): ActivityStatus => {
  const value = typeof status === "string" ? status.trim().toLowerCase() : ""
  return RUNNING.has(value) ? "running" : FAILED.has(value) ? "failed" : STOPPED.has(value) ? "stopped" : "done"
}

// A stored call's preview leaves its result pictures out and counts them; a counted call is read when it is shown.
const READ_TOOL = /^(?:mcp__.+__)?(?:chariox[._])?(?:read|read_?file|read_?artifact)$/i
const IMAGE_FILE = /\.(?:png|jpe?g|gif|webp|bmp|avif|heic|tiff?)$/i
// The image file a call views or reads: such a call stores only the path, never the picture, so it is drawn from the file once shown.
function pictureFile(raw: Record<string, unknown>): string | undefined {
  const tool = typeof raw.tool === "string" ? raw.tool.trim() : ""
  const input = raw.input && typeof raw.input === "object" ? raw.input as Record<string, unknown> : {}
  const path = [input.file_path, input.filePath, input.path].find((value): value is string => typeof value === "string")?.trim()
  if (!path) return undefined
  return /^view_?image$/i.test(tool) || (READ_TOOL.test(tool) && IMAGE_FILE.test(path)) ? path : undefined
}
function returnsPicture(raw: Record<string, unknown>): boolean {
  return typeof raw.imageCount === "number" && raw.imageCount > 0
}
// Browser, slice, and computer-use screenshots are agent inspection frames: keep them folded behind the tool row chevron
// instead of rendering tall webpage screenshots inline above the reply.
function isToolScreenshot(raw: Record<string, unknown>): boolean {
  const tool = typeof raw.tool === "string" ? raw.tool.trim().toLowerCase() : ""
  if (!tool) return false
  if (tool.includes("screenshot") || tool.includes("kernel_browser") || tool.includes("kernel.browser")) return true
  const input = raw.input && typeof raw.input === "object" ? raw.input as Record<string, unknown> : null
  const command = input?.command && typeof input.command === "object" ? input.command as Record<string, unknown> : null
  const op = typeof command?.op === "string" ? command.op : typeof input?.op === "string" ? input.op : typeof input?.action === "string" ? input.action : ""
  return /screenshot|snapshot/i.test(op)
}
// Internal event-bus housekeeping calls stay in the transcript but fold behind a collapsed summary row even when alone.
function isHousekeepingTool(raw: Record<string, unknown>): boolean {
  const tool = typeof raw.tool === "string" ? raw.tool.trim() : ""
  if (!tool) return false
  const mcp = tool.match(/^mcp__(.+?)__(.+)$/i)
  if (mcp) {
    const server = mcp[1]!.trim().toLowerCase()
    const name = mcp[2]!.trim()
    if (/^(?:chariox[._])?chariox[._]events[._]/i.test(name)) return true
    return server === "chariox" && /^(?:chariox[._])?events[._]/i.test(name)
  }
  if (/^(?:mcp[._]chariox[._]|chariox[._])(?:chariox[._])?events[._]/i.test(tool)) return true
  const server = typeof raw.title === "string" ? raw.title.trim().toLowerCase() : ""
  return server === "chariox" && /^(?:chariox[._])?events[._]/i.test(tool)
}

/** `pictured`: the call's result is a picture (one it returned, or one its stored preview counts). */
/** `summary`: the call in words alone, the title without a command line. */
/** `background`: the call the agent left running after its turn moved on, and when it started and finished, when the call says so. */
/** `words`: what the call does in the agent's own words, its description, when it has one. */
/** `waitBroken`: an agent's wait that was stopped or lost what it waited on: it never folds into a group. */
/** `job`: the kernel's row of a command it runs as a job (on this machine or another): it runs until the job ends, whatever the turn did. */
export type ToolRow = { readonly title: string; readonly summary: string; readonly hint: string | undefined; readonly member: ActivityMember; readonly display: ToolDisplay | null; readonly pictured: boolean; readonly screenshot?: true; readonly housekeeping?: true; readonly timing?: ToolTiming; readonly background?: BackgroundCall; readonly waitBroken?: true; readonly words?: string; readonly job?: true; /** The phone call this row leads to; `kernelId`: the machine that has it, when it is not the Room's own. */ readonly phoneCall?: PhoneCallRef }
export type PhoneCallRef = { readonly callId: string; readonly kernelId?: string }
/** `wait`: the kernel's row for an agent's wait, which has its own words. */
export type ToolTiming = { readonly startedAt: number | undefined; readonly finishedAt: number | undefined }
export type BackgroundCall = ToolTiming & { readonly wait?: true; /** The task the kernel's wait row belongs to, which a person ends the wait through. */ readonly taskId?: string }

const instant = (value: unknown) => typeof value === "number" && Number.isFinite(value) ? value : undefined
function backgroundCall(raw: Record<string, unknown>): BackgroundCall | undefined {
  const wait = raw.tool === "chariox.wait"
  if (!wait && raw.background !== true) return undefined
  return { startedAt: instant(raw.started_at_ms), finishedAt: instant(raw.finished_at_ms), ...wait ? { wait: true as const, ...typeof raw.work_id === "string" ? { taskId: raw.work_id } : {} } : {} }
}

/** The call of the kernel's row about the text of a phone call. */
function phoneCallOf(raw: Record<string, unknown>): PhoneCallRef | undefined {
  if (raw.tool !== "chariox.call.text" || !raw.input || typeof raw.input !== "object") return undefined
  const { call_id: callId, kernel_id: kernelId } = raw.input as Record<string, unknown>
  if (typeof callId !== "string" || !callId) return undefined
  return { callId, ...typeof kernelId === "string" && kernelId ? { kernelId } : {} }
}

interface ParsedToolSnapshot {
  readonly display: ToolDisplay | null
  readonly row: ToolRow
  readonly hasContent: boolean
  readonly hasDetails: boolean
  readonly callId: string
  readonly imageBlocks: readonly ToolDisplayBlock[]
  readonly detailBlocks: readonly ToolDisplayBlock[]
  readonly inlinePictureFile: string | undefined
}

const EMPTY_BLOCKS: readonly ToolDisplayBlock[] = []
const MAX_SNAPSHOT_ENTRIES = 256
const MAX_SNAPSHOT_BYTES = 2 * 1024 * 1024
const MAX_SNAPSHOT_ENTRY_BYTES = 512 * 1024

const snapshotCache = new Map<string, ParsedToolSnapshot>()
let snapshotCacheBytes = 0
let lastOversizedSnapshot: { readonly text: string; readonly snapshot: ParsedToolSnapshot } | null = null

function parseToolSnapshotUncached(text: string): ParsedToolSnapshot {
  const display = parseToolDisplay(text)
  if (!display) {
    const hasText = text.trim() !== ""
    return {
      display: null,
      row: { title: "Tool output", summary: "Tool output", hint: undefined, member: toolMember("Tool output", "done"), display: null, pictured: false },
      hasContent: hasText,
      hasDetails: hasText,
      callId: "Tool output",
      imageBlocks: EMPTY_BLOCKS,
      detailBlocks: EMPTY_BLOCKS,
      inlinePictureFile: undefined,
    }
  }
  const raw = JSON.parse(text) as Record<string, unknown>
  const background = backgroundCall(raw)
  const rawStatus = activityStatus(display.status)
  // A wait that ended normally (woken, timed out) folds into "Called N tools" like event-bus housekeeping and never marks its group
  // failed. One that was stopped or lost what it waited on is a row of its own, with the status it has.
  const wait = background?.wait ? waitEnding(raw, rawStatus) : null
  // A background call runs from its own start to its own end, whatever its launch call returned.
  const status: ActivityStatus = wait === "normal"
    ? "done"
    : wait === null && background?.startedAt !== undefined && background.finishedAt === undefined ? "running" : rawStatus
  const title = toolCallTitle(display, raw, wait)
  let images: ToolDisplayBlock[] | null = null
  let details: ToolDisplayBlock[] | null = null
  for (const block of display.blocks) {
    if (block.kind === "image") (images ??= []).push(block)
    else (details ??= []).push(block)
  }
  const imageBlocks = images ?? EMPTY_BLOCKS
  const detailBlocks = details ?? EMPTY_BLOCKS
  const screenshot = isToolScreenshot(raw)
  const housekeeping = wait === "normal" || isHousekeepingTool(raw)
  const pictured = !screenshot && (returnsPicture(raw) || imageBlocks.length > 0)
  const words = toolCallWords(raw)
  const startedAt = instant(raw.started_at_ms), finishedAt = instant(raw.finished_at_ms)
  const timing = background ?? (startedAt !== undefined && (status === "running" || finishedAt !== undefined) ? { startedAt, finishedAt } : undefined)
  const job = raw.tool === "chariox.jobs.run" && typeof raw.id === "string" && raw.id.startsWith("job:")
  const phoneCall = phoneCallOf(raw)
  const row: ToolRow = { title, summary: toolCallSummary(display, raw), hint: toolCallHint(display), member: toolMember(display.title, status), display, pictured, ...screenshot ? { screenshot: true as const } : {}, ...housekeeping ? { housekeeping: true as const } : {}, ...timing ? { timing } : {}, ...background ? { background } : {}, ...wait === "broken" ? { waitBroken: true as const } : {}, ...words ? { words } : {}, ...job ? { job: true as const } : {}, ...phoneCall ? { phoneCall } : {} }
  // One picture or one note: a result the kernel left its picture out of says so, and the file is not drawn next to that.
  const omitted = typeof raw.images_omitted === "number" && raw.images_omitted > 0
  const inlinePictureFile = omitted || imageBlocks.length > 0 ? undefined : pictureFile(raw)
  return {
    display,
    row,
    hasContent: display.blocks.length > 0 || inlinePictureFile !== undefined,
    hasDetails: detailBlocks.length > 0,
    callId: typeof raw.id === "string" && raw.id ? raw.id : title,
    imageBlocks,
    detailBlocks,
    inlinePictureFile,
  }
}

function readToolSnapshot(text: string): ParsedToolSnapshot {
  if (text.length > MAX_SNAPSHOT_ENTRY_BYTES) {
    if (lastOversizedSnapshot !== null && lastOversizedSnapshot.text === text) return lastOversizedSnapshot.snapshot
    const snapshot = parseToolSnapshotUncached(text)
    lastOversizedSnapshot = { text, snapshot }
    return snapshot
  }
  const hit = snapshotCache.get(text)
  if (hit !== undefined) {
    snapshotCache.delete(text)
    snapshotCache.set(text, hit)
    return hit
  }
  const snapshot = parseToolSnapshotUncached(text)
  while (snapshotCache.size >= MAX_SNAPSHOT_ENTRIES || snapshotCacheBytes + text.length > MAX_SNAPSHOT_BYTES) {
    const oldest = snapshotCache.keys().next().value
    if (oldest === undefined) break
    snapshotCache.delete(oldest)
    snapshotCacheBytes -= oldest.length
  }
  snapshotCache.set(text, snapshot)
  snapshotCacheBytes += text.length
  return snapshot
}

/** The row of one tool snapshot (a history entry, or a blob's preview); text that is not a tool snapshot is a generic named call. */
export function toolRow(text: string): ToolRow {
  return readToolSnapshot(text).row
}

/** The Room keeps no word of a phone call: its row opens exactly this call in Recents, on the machine that has it. */
export const PhoneCallRow = memo(function PhoneCallRow({ call, title }: { readonly call: PhoneCallRef; readonly title: string }) {
  const openPhone = useContext(OpenPhoneContext)
  const roomKernelId = useContext(PaneMentionContext)?.kernelId
  const { callId, kernelId = roomKernelId } = call
  if (!openPhone || !kernelId) return <ActivityRow title={title} status="done" />
  return <section className="ap-step">
    <ActionControl action="app.open"><button type="button" className="ap-step-row" data-phone-call-row={callId} onClick={() => openPhone(kernelId as KernelId, "recents", callId)}>
      <span className="ap-what ap-link" title={title}>{title}</span>
      <Icon name="chevron" />
    </button></ActionControl>
  </section>
})

/** A tool call as one row, its content shown under it. A pictured call keeps its image visible and folds raw details behind its chevron. */
export const PaneTool = memo(function PaneTool({ text }: { readonly text: string }) {
  const { row, hasDetails, callId } = readToolSnapshot(text)
  if (row.phoneCall) return <PhoneCallRow call={row.phoneCall} title={row.title} />
  if (row.pictured) {
    const images = <ToolBody text={text} part="images" />
    if (hasDetails) {
      return <CallRow id={`pane-tool:${callId}`} title={row.title} hint={row.hint} status={row.member.status} always={images}><ToolBody text={text} part="details" /></CallRow>
    }
    return <ActivityRow title={row.title} hint={row.hint} status={row.member.status}>{images}</ActivityRow>
  }
  if (row.screenshot) {
    return <CallRow id={`pane-tool:${callId}`} title={row.title} hint={row.hint} status={row.member.status}><ToolBody text={text} /></CallRow>
  }
  return <ActivityRow title={row.title} hint={row.hint} status={row.member.status}><ToolBody text={text} /></ActivityRow>
})

/** Whether a tool snapshot has anything to show once opened: a row with a chevron never opens to nothing. */
export function toolHasContent(text: string): boolean {
  return readToolSnapshot(text).hasContent
}

/** Whether a tool snapshot has non-image details (input, output, error, diff) to disclose behind a chevron. */
export function toolHasDetails(text: string): boolean {
  return readToolSnapshot(text).hasDetails
}

/** The content of one tool snapshot: what it ran, what it changed, what came back. */
export const ToolBody = memo(function ToolBody({ text, part = "all" }: { readonly text: string; readonly part?: "all" | "images" | "details" }) {
  const snapshot = readToolSnapshot(text)
  if (!snapshot.display) return part === "images" ? null : <PaneCode text={text} output limit={8} />
  // Row 763: expanding a successful browser/tool screenshot shows the picture alone without raw Input/Output JSON metadata.
  const screenshotPictureOnly = part === "all"
    && snapshot.row.screenshot === true
    && snapshot.row.member.status !== "failed"
    && (snapshot.imageBlocks.length > 0 || snapshot.inlinePictureFile !== undefined)
  const file = part === "details" ? undefined : snapshot.inlinePictureFile
  const blocks = part === "images" || screenshotPictureOnly
    ? snapshot.imageBlocks
    : part === "details"
      ? snapshot.detailBlocks
      : snapshot.display.blocks
  return <>{blocks.map((block: ToolDisplayBlock, index: number) => <ToolBlock key={index} block={block} />)}{file ? <WorkspaceImage path={file} caption={file.split(/[\\/]/).pop() ?? file} /> : null}</>
})

const SHELL = /^(?:bash|sh|zsh|shell|console)$/

const ToolBlock = memo(function ToolBlock({ block }: { readonly block: ToolDisplayBlock }) {
  if (block.kind === "text") return <PaneMarkdown text={block.text} />
  // A shell call opened: its command in its own box, what it printed under it as plain text.
  if (block.kind === "code" && SHELL.test(block.language) && block.text.startsWith("$ ")) return <PaneCode text={block.text} language={block.language} limit={8} bare />
  if (block.kind === "code") return <PaneCode text={block.text} language={block.language} output={block.language === "text"} limit={8} bare={block.language === "text"} />
  if (block.kind === "json") return <JsonToolCode value={block.value} />
  if (block.kind === "table") {
    return <table className={`ap-table${block.columns.length > 4 ? " ap-wide" : ""}`}><thead><tr>{block.columns.map((column: string, index: number) => <th key={index}>{column}</th>)}</tr></thead><tbody>{block.rows.map((row: readonly string[], index: number) => <tr key={index}>{row.map((cell, column) => <td key={column} data-th={block.columns[column]}>{cell}</td>)}</tr>)}</tbody></table>
  }
  if (block.kind === "image") return <PaneImage src={block.src} caption={block.alt ?? "Result image"} showCaption={false} />
  if (block.kind === "patch") return <>{block.files.map((file: PatchFile, index: number) => <PatchCode key={index} file={file} />)}</>
  return null
})

const JsonToolCode = memo(function JsonToolCode({ value }: { readonly value: unknown }) {
  const text = useMemo(() => JSON.stringify(value, null, 2), [value])
  return <PaneCode text={text} language="json" limit={8} />
})

const PatchCode = memo(function PatchCode({ file }: { readonly file: PatchFile }) {
  const filename = useWorkspaceRelative(file.filePath)
  const text = useMemo(() => patchText(file), [file])
  // The diff view draws added and removed lines only; a file with no diff (deleted, moved, binary) shows its note as plain text.
  return <PaneCode language={file.diff === null ? "text" : "diff"} filename={filename} text={text} limit={8} />
})

type PatchFile = { readonly kind: string; readonly filePath: string; readonly diff: string | null; readonly note?: string | undefined }

// The complete diff keeps both sides of a change; the new-file preview drops every removed line.
function patchText(file: PatchFile): string {
  if (file.diff === null) return file.note ?? (file.kind === "delete" ? "File deleted" : "No diff available")
  return parseUnifiedDiff(file.diff).flatMap(part => part.rows).map(row => row.kind === "gap" ? "⋮" : row.kind === "meta" ? row.text : `${row.line === "added" ? "+" : row.line === "removed" ? "-" : " "}${row.text}`).join("\n")
}

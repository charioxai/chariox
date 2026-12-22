// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ShellLink } from "./shell-link.js"
import { createContext, memo, useContext, type ReactNode } from "react"
import type { KernelFiles, RoomAgent, RoomSession } from "@chariox/terminal-domain"
import type { AppLinkResolutionScope } from "./app-deep-links.js"
import { useFileExistence } from "./data/use-file-existence.js"
import { Icon } from "./icon.js"

/** Checks whether an `href` uses an explicitly safe clickable scheme (never `javascript:`, `data:`, `file:`, `vbscript:`, `blob:`). */
export function isSafeLinkHref(href: string): boolean {
  const trimmed = href.trim()
  if (!trimmed || /[\u0000-\u001F\u007F]/.test(trimmed)) return false
  try {
    return /^(?:https?|mailto|chariox-app):$/.test(new URL(trimmed).protocol)
  } catch {
    return false
  }
}

export type PaneFileLocation = "known" | { readonly files: KernelFiles; readonly path: string }

export interface PaneAppLinkRenderer {
  readonly renderLink: (href: string, label: string, scope?: AppLinkResolutionScope) => ReactNode | null
  readonly renderBare: (text: string, scope: AppLinkResolutionScope | undefined, renderFiles: (chunk: string, keyPrefix: string) => ReactNode) => ReactNode
}

/** Lazy rich deep-link renderer for Agent Pane transcripts. */
export const PaneAppLinkContext = createContext<PaneAppLinkRenderer | undefined>(undefined)

/** An agent a message can name with @. */
export type Mentioned = Pick<RoomAgent, "id" | "name">

export const PaneMentionContext = createContext<{
  readonly kernelId?: string
  readonly roomId?: string
  readonly agents: readonly Mentioned[]
  readonly go: (id: string) => void
  readonly openFile?: (path: string) => void
  readonly locateFile?: (path: string) => PaneFileLocation | null
  readonly readImage?: (path: string) => ReturnType<RoomSession["readImage"]>
  readonly readVisual?: (path: string) => ReturnType<RoomSession["readVisual"]>
} | null>(null)

/** Shows a file a transcript names in the Room's Files view. A pane outside a Room has none, and its paths stay plain text. */
export const PaneOpenFileContext = createContext<{
  readonly open: (agentId: string, reference: string) => void
  readonly locate: (agentId: string, reference: string) => PaneFileLocation | null
} | undefined>(undefined)

const CheckedFileReference = memo(function CheckedFileReference({ target, link, children }: { readonly target: Exclude<PaneFileLocation, "known">; readonly link: ReactNode; readonly children: ReactNode }) {
  return useFileExistence(target.files, target.path) ? link : children
})

export const FileReference = memo(function FileReference({ path, children }: { readonly path: string; readonly children: ReactNode }) {
  const room = useContext(PaneMentionContext)
  const target = room?.locateFile?.(path)
  const open = room?.openFile
  if (!open || !target) return children
  const link = <ShellLink className="ap-path" href={`#file-${encodeURIComponent(path)}`} title="Open in Files" onClick={event => { event.preventDefault(); open(path) }}><Icon name="code" />{children}</ShellLink>
  return target === "known" ? link : <CheckedFileReference target={target} link={link}>{children}</CheckedFileReference>
})

const FILE_REF_PATTERN = /(?<![\w:/])((?:\/|\.{1,2}\/)?(?:[\w@.-]+\/)+[\w@.-]+(?::[1-9]\d*(?::[1-9]\d*)?)?|[\w@.-]+\.[a-z0-9]+:[1-9]\d*(?::[1-9]\d*)?)/gi

type MentionAgents = readonly Mentioned[]
type MentionMatcher = { readonly pattern: RegExp; readonly byName: ReadonlyMap<string, string> } | null
const mentionMatchers = new WeakMap<MentionAgents, MentionMatcher>()

function mentionMatcherFor(agents: MentionAgents): MentionMatcher {
  const cached = mentionMatchers.get(agents)
  if (cached !== undefined) return cached
  const byName = new Map<string, string>()
  const escaped: string[] = []
  for (const agent of agents) {
    const clean = agent.name.replace(/^@/, "")
    if (!clean || byName.has(clean)) continue
    byName.set(clean, agent.id)
    escaped.push(clean.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"))
  }
  const matcher: MentionMatcher = escaped.length === 0
    ? null
    : {
        pattern: new RegExp(`@(${escaped.sort((a, b) => b.length - a.length).join("|")})(?![\\p{L}\\p{N}_-])`, "gu"),
        byName,
      }
  mentionMatchers.set(agents, matcher)
  return matcher
}

const FileReferences = memo(function FileReferences({ text }: { readonly text: string }) {
  const room = useContext(PaneMentionContext)
  const appLinks = useContext(PaneAppLinkContext)
  const renderFiles = (chunk: string, keyPrefix: string): ReactNode => {
    if (!room?.openFile || (!chunk.includes("/") && !chunk.includes(":"))) return chunk
    const content: ReactNode[] = []
    let from = 0
    for (const match of chunk.matchAll(FILE_REF_PATTERN)) {
      const path = match[0].replace(/[.,;]+$/, "")
      content.push(chunk.slice(from, match.index), <FileReference key={`${keyPrefix}-${match.index}`} path={path}>{path}</FileReference>)
      from = match.index! + path.length
    }
    if (from === 0) return chunk
    content.push(chunk.slice(from))
    return <>{content}</>
  }
  if (!appLinks || !text.includes("chariox-app://")) return renderFiles(text, "f")
  const scope = room?.kernelId || room?.roomId ? { kernelId: room.kernelId ?? null, roomId: room.roomId ?? null } : undefined
  return appLinks.renderBare(text, scope, renderFiles)
})

export const ReferenceText = memo(function ReferenceText({ text }: { readonly text: string }) {
  const room = useContext(PaneMentionContext)
  if (!room || !room.agents.length || !text.includes("@")) return <FileReferences text={text} />
  const matcher = mentionMatcherFor(room.agents)
  if (!matcher) return <FileReferences text={text} />
  const content: ReactNode[] = []
  let from = 0
  for (const match of text.matchAll(matcher.pattern)) {
    if (match.index! > 0 && /[\p{L}\p{N}_]/u.test(text[match.index! - 1]!)) continue
    const name = match[1]!
    const id = matcher.byName.get(name)
    if (!id) continue
    content.push(<FileReferences key={`text-${from}`} text={text.slice(from, match.index)} />, <ShellLink key={match.index} className="ap-ref" href={`#agent-${encodeURIComponent(id)}`} title={`Go to @${name}`} onClick={event => { event.preventDefault(); room.go(id) }}>{match[0]}</ShellLink>)
    from = match.index! + match[0].length
  }
  if (from === 0) return <FileReferences text={text} />
  content.push(<FileReferences key={`text-${from}`} text={text.slice(from)} />)
  return <>{content}</>
})

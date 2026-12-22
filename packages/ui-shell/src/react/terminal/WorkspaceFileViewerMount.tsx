// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type ReactElement } from "react"
import { IconFileText, IconRefresh, IconX } from "@tabler/icons-react"
import { Button } from "../../design-system/index.js"

type WorkspaceCodeTokenView = {
  readonly text: string
  readonly className?: "comment" | "keyword" | "number" | "property" | "string"
}

type WorkspaceCodeLineView = {
  readonly number: number
  readonly tokens: readonly WorkspaceCodeTokenView[]
}

type WorkspaceFileViewerBodyView =
  | { readonly kind: "message"; readonly message: string }
  | { readonly kind: "code"; readonly language: string; readonly lines: readonly WorkspaceCodeLineView[] }

export type WorkspaceFileViewerView = {
  readonly title: string
  readonly pathLabel: string
  readonly icon: string
  readonly statusText: string
  readonly additions: number
  readonly deletions: number
  readonly truncated: boolean
  readonly canRefresh: boolean
  readonly body: WorkspaceFileViewerBodyView
}

export const WorkspaceFileViewer = memo(function WorkspaceFileViewer({ state }: { readonly state: WorkspaceFileViewerView }): ReactElement {
  const hasStats = Boolean(state.additions || state.deletions)
  return (
    <div className="workspace-file-viewer-overlay" data-workspace-file-viewer-close>
      <section className="workspace-file-viewer" role="dialog" aria-modal="true" aria-label={`View ${state.title}`}>
        <header className="workspace-file-viewer-header">
          <span className="workspace-file-viewer-icon" aria-hidden="true"><IconFileText size={16} stroke={1.8} /></span>
          <div>
            <strong>{state.title}</strong>
            <span>{state.pathLabel}</span>
          </div>
          <Button type="button" data-workspace-file-viewer-refresh aria-label="Refresh file" disabled={!state.canRefresh}><IconRefresh aria-hidden="true" size={15} stroke={2} /></Button>
          <Button type="button" data-workspace-file-viewer-close-button aria-label="Close file viewer"><IconX aria-hidden="true" size={16} stroke={2} /></Button>
        </header>
        <div className="workspace-file-viewer-meta">
          <span>{state.statusText}</span>
          {hasStats ? <span><em>+{state.additions}</em> <strong>-{state.deletions}</strong></span> : null}
        </div>
        {state.truncated ? <div className="workspace-file-viewer-notice">preview truncated at the requested byte limit</div> : null}
        <div className="workspace-file-viewer-body" data-workspace-file-viewer-body>
          <WorkspaceFileViewerBody body={state.body} />
        </div>
      </section>
    </div>
  )
})

const WorkspaceFileViewerBody = memo(function WorkspaceFileViewerBody({ body }: { readonly body: WorkspaceFileViewerBodyView }): ReactElement {
  if (body.kind === "message") {
    return <p className="drawer-empty">{body.message}</p>
  }
  return (
    <pre className="workspace-code-viewer" data-language={body.language}>
      {body.lines.map((line) => (
        <span className="workspace-code-line" key={line.number}>
          <span className="workspace-code-line-number">{line.number}</span>
          <code>
            {line.tokens.map((token, index) => token.className
              ? <span className={`workspace-code-token ${token.className}`} key={index}>{token.text}</span>
              : <span key={index}>{token.text}</span>)}
          </code>
        </span>
      ))}
    </pre>
  )
})

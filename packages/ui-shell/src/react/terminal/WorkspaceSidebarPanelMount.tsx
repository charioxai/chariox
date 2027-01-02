// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { Checkbox } from "../../design-system/Checkbox.js"
import { OpenArea } from "../../design-system/OpenArea.js"
import { memo, type CSSProperties, type ReactElement, useLayoutEffect, useRef } from "react"
import {
  IconChevronDown,
  IconGitCompare,
  IconRefresh,
  IconSparkles,
} from "@tabler/icons-react"

import { Button, Input, PanelShell, ScrollArea, Textarea } from "../../design-system/index.js"
import { WorkspaceFileViewer, type WorkspaceFileViewerView } from "./WorkspaceFileViewerMount.js"

type WorkspaceGitPrimaryActionView = "commit-push" | "commit" | "push" | "force-push"
type WorkspacePanelTabView = "changes" | "files"

type WorkspaceDirectoryEditorView = {
  readonly draft: string
  readonly suggestions: readonly string[]
  readonly selectedIndex: number
  readonly status: string
}

type WorkspaceWorktreeButtonView = {
  readonly label: string
  readonly disabled: boolean
  readonly picker: boolean
}

type WorkspaceChangeRowView = {
  readonly path: string
  readonly title: string
  readonly icon: string
  readonly name: string
  readonly directory: string
  readonly status: string
  readonly statusKey: string
  readonly statusLabel: string
}

type WorkspaceRepoRowView = {
  readonly key: string
  readonly depth: number
  readonly kind: "directory" | "file" | "loading" | "truncated"
  readonly path: string
  readonly name: string
  readonly icon: string
  readonly expanded: boolean
  readonly changed: boolean
  readonly additions: number
  readonly deletions: number
}

type WorkspacePanelBodyView =
  | { readonly kind: "message"; readonly message: string }
  | { readonly kind: "changes"; readonly rows: readonly WorkspaceChangeRowView[] }
  | { readonly kind: "repo"; readonly rows: readonly WorkspaceRepoRowView[] }

type WorkspaceCommitMenuActionView = {
  readonly action: WorkspaceGitPrimaryActionView
  readonly icon: string
  readonly label: string
  readonly selected: boolean
  readonly disabled: boolean
}

type WorkspaceWorktreePickerOptionView = {
  readonly id: string
  readonly label: string
  readonly path: string
  readonly selected: boolean
}

export type WorkspaceWorktreePickerView = {
  readonly selectedIndex: number
  readonly options: readonly WorkspaceWorktreePickerOptionView[]
}

type WorkspaceComparePickerOptionView = {
  readonly value: string
  readonly detail: string
  readonly selected: boolean
}

type WorkspaceComparePickerView = {
  readonly options: readonly WorkspaceComparePickerOptionView[]
  readonly customRef: string
}

type WorkspaceActionDialogView = {
  readonly kind: "create-worktree" | "delete-worktree"
  readonly title: string
  readonly submitLabel: string
  readonly danger: boolean
  readonly submitDisabled: boolean
  readonly submitText: string
  readonly status: string
  readonly message: string
  readonly createMode: "auto" | "custom"
  readonly baseRefDraft: string
  readonly basePlaceholder: string
  readonly branchDraft: string
  readonly pathDraft: string
  readonly forceDelete: boolean
  readonly selectedWorktreeLabel: string
  readonly selectedWorktreePath: string
  readonly blockers: readonly string[]
}

export type WorkspaceSidebarPanelView = {
  readonly repoLabel: string
  readonly directoryEditing: boolean
  readonly directoryPath: string
  readonly directoryEditor: WorkspaceDirectoryEditorView
  readonly worktree: WorkspaceWorktreeButtonView
  readonly actions: {
    readonly createWorktreeDisabled: boolean
    readonly deleteWorktreeDisabled: boolean
  }
  readonly compareRef: string
  readonly activeTab: WorkspacePanelTabView
  readonly tabs: readonly {
    readonly tab: WorkspacePanelTabView
    readonly label: string
    readonly selected: boolean
  }[]
  readonly body: WorkspacePanelBodyView
  readonly gitStatus: {
    readonly visible: boolean
    readonly state: string
    readonly message: string
  }
  readonly commitMessage: string
  readonly commitRows: number
  readonly generateDisabled: boolean
  readonly generateTitle: string
  readonly generatingCommitMessage: boolean
  readonly primaryAction: WorkspaceGitPrimaryActionView
  readonly primaryActionIcon: string
  readonly primaryActionTitle: string
  readonly primaryDisabled: boolean
  readonly commitMenuDisabled: boolean
  readonly commitMenu: readonly WorkspaceCommitMenuActionView[]
  readonly commitMenuOpen: boolean
  readonly fileViewer: WorkspaceFileViewerView | null
  readonly worktreePicker: WorkspaceWorktreePickerView | null
  readonly comparePicker: WorkspaceComparePickerView | null
  readonly actionDialog: WorkspaceActionDialogView | null
}

export const WorkspaceSidebarPanel = memo(function WorkspaceSidebarPanel({ state }: { readonly state: WorkspaceSidebarPanelView }): ReactElement {
  return (
    <PanelShell
      title="Workspace"
      meta={<span>{state.repoLabel || "not a repo"}</span>}
      headerClassName="workspace-panel-header"
      className="workspace-panel"
    >
      <section className="workspace-panel-location" aria-label="Workspace location">
        <div className="workspace-panel-field">
          <span>directory</span>
          {state.directoryEditing ? <WorkspaceDirectoryEditor editor={state.directoryEditor} /> : (
            <Button className="workspace-panel-value-button" type="button" data-workspace-panel-edit-directory>
              {state.directoryPath || "select directory"}
            </Button>
          )}
        </div>
        <div className="workspace-panel-field">
          <span>worktree</span>
          <WorkspaceWorktreeButton worktree={state.worktree} />
        </div>
        <div className="workspace-panel-actions" aria-label="Workspace actions">
          <Button type="button" data-workspace-panel-action="create-worktree" disabled={state.actions.createWorktreeDisabled}>create new WT</Button>
          <Button type="button" data-workspace-panel-action="delete-worktree" disabled={state.actions.deleteWorktreeDisabled}>delete WT</Button>
        </div>
        <WorkspaceCompareRow compareRef={state.compareRef} />
      </section>
      <section className="workspace-panel-body" aria-label="Workspace git status">
        <div className="workspace-panel-tabs" role="tablist" aria-label="Workspace sections">
          {state.tabs.map((tab) => (
            <Button
              type="button"
              role="tab"
              data-workspace-panel-tab={tab.tab}
              aria-selected={tab.selected ? "true" : "false"}
              aria-current={tab.selected ? "page" : undefined}
              key={tab.tab}
            >
              {tab.label}
            </Button>
          ))}
          <Button variant="minimal" className="workspace-panel-refresh" type="button" data-workspace-panel-refresh aria-label="Refresh workspace">
            <IconRefresh aria-hidden="true" size={15} stroke={2} />
          </Button>
        </div>
        <ScrollArea className="workspace-panel-content">
          <WorkspacePanelBody body={state.body} />
        </ScrollArea>
      </section>
      <footer className="workspace-panel-footer">
        {state.gitStatus.visible ? <div className="workspace-panel-git-status" data-state={state.gitStatus.state}>{state.gitStatus.message}</div> : null}
        <label className="workspace-panel-commit-message">
          <WorkspaceCommitMessage value={state.commitMessage} rows={state.commitRows} />
          <Button
            type="button"
            data-workspace-panel-generate-commit-message
            aria-label={state.generatingCommitMessage ? "Generating commit message" : "Generate commit message"}
            title={state.generateTitle}
            disabled={state.generateDisabled}
          >
            {state.generatingCommitMessage ? <span className="workspace-panel-button-spinner" aria-hidden="true" /> : <IconSparkles aria-hidden="true" size={16} stroke={1.8} />}
          </Button>
        </label>
        <div className="workspace-panel-footer-actions">
          <Button className="workspace-panel-commit" type="button" data-workspace-panel-run-primary-git-action disabled={state.primaryDisabled}>
            <span>{state.primaryActionIcon}</span>
            <span className="workspace-panel-commit-label">{state.primaryActionTitle}</span>
          </Button>
          <Button className="workspace-panel-commit-caret" type="button" data-workspace-panel-commit-menu aria-label="Workspace git actions" disabled={state.commitMenuDisabled}>
            <IconChevronDown aria-hidden="true" size={16} stroke={2} />
          </Button>
          {state.commitMenuOpen ? <WorkspaceCommitMenu actions={state.commitMenu} /> : null}
        </div>
      </footer>
      {state.fileViewer ? <WorkspaceFileViewer state={state.fileViewer} /> : null}
      {state.comparePicker ? <WorkspaceComparePicker picker={state.comparePicker} /> : null}
      {state.worktreePicker ? <WorkspaceWorktreePicker picker={state.worktreePicker} /> : null}
      {state.actionDialog ? <WorkspaceActionDialog dialog={state.actionDialog} /> : null}
    </PanelShell>
  )
})

function WorkspaceDirectoryEditor({ editor }: { readonly editor: WorkspaceDirectoryEditorView }): ReactElement {
  return (
    <span className="workspace-panel-directory-editor">
      <WorkspaceDirectoryInput value={editor.draft} />
      {editor.suggestions.length || editor.status ? (
        <span className="workspace-panel-suggestions" role="listbox">
          {editor.suggestions.map((directory, index) => (
            <Button
              className={index === editor.selectedIndex ? "selected" : ""}
              type="button"
              role="option"
              id={`workspace-panel-directory-suggestions-option-${index}`}
              data-workspace-panel-directory-suggestion={index}
              aria-selected={index === editor.selectedIndex ? "true" : "false"}
              key={`${index}:${directory}`}
            >
              {directory}
            </Button>
          ))}
          {editor.status ? <em>{editor.status}</em> : null}
        </span>
      ) : null}
    </span>
  )
}

function WorkspaceWorktreeButton({ worktree }: { readonly worktree: WorkspaceWorktreeButtonView }): ReactElement {
  if (!worktree.picker) {
    return <Button className="workspace-panel-value-button" type="button" disabled>{worktree.label}</Button>
  }
  return (
    <Button className="workspace-panel-value-button workspace-panel-picker-button" type="button" data-workspace-panel-worktree-open aria-label="Workspace worktree" disabled={worktree.disabled}>
      <span>{worktree.label}</span>
      <IconChevronDown aria-hidden="true" size={14} stroke={2} />
    </Button>
  )
}

function WorkspaceCompareRow({ compareRef }: { readonly compareRef: string }): ReactElement {
  return (
    <div className="workspace-panel-compare-row">
      <span className="workspace-panel-compare-icon"><IconGitCompare aria-hidden="true" size={15} stroke={1.8} /></span>
      <span>Compare against:</span>
      <Button className="workspace-panel-compare-button" type="button" data-workspace-panel-compare>
        <span>{compareRef}</span>
        <IconChevronDown aria-hidden="true" size={14} stroke={2} />
      </Button>
      <span className="workspace-panel-spacer" />
    </div>
  )
}

function WorkspacePanelBody({ body }: { readonly body: WorkspacePanelBodyView }): ReactElement {
  if (body.kind === "message") {
    return <p className="drawer-empty">{body.message}</p>
  }
  if (body.kind === "changes") {
    return (
      <div className="workspace-change-list" aria-label="Changed files preview">
        {body.rows.map((row) => (
          <div className="workspace-change-row changed-file" data-workspace-repo-file-open={row.path} title={row.title} key={row.path}>
            <span className="workspace-file-icon" aria-hidden="true">{row.icon}</span>
            <span className="workspace-change-file-text">
              <span className="workspace-change-name">{row.name}</span>
              {row.directory ? <span className="workspace-change-path">{row.directory}</span> : null}
            </span>
            <span className="workspace-change-status" data-status={row.statusKey} aria-label={row.status}>{row.statusLabel}</span>
          </div>
        ))}
      </div>
    )
  }
  return (
    <div className="workspace-repo-tree" aria-label="Repository files">
      {body.rows.map((row) => <WorkspaceRepoRow row={row} key={row.key} />)}
    </div>
  )
}

function WorkspaceRepoRow({ row }: { readonly row: WorkspaceRepoRowView }): ReactElement {
  const style = { "--depth": row.depth } as CSSProperties
  if (row.kind === "loading") {
    return (
      <div className="workspace-change-row file" style={style}>
        <span />
        <span className="workspace-file-icon" />
        <span className="workspace-change-name">{row.name}</span>
      </div>
    )
  }
  if (row.kind === "truncated") {
    return (
      <div className="workspace-change-row file workspace-repo-truncated-row" style={style}>
        <span />
        <span className="workspace-file-icon" />
        <span className="workspace-change-name">{row.name}</span>
      </div>
    )
  }
  const directory = row.kind === "directory"
  return (
    <div className={`workspace-change-row ${directory ? "folder" : "file"}`} style={style} data-workspace-repo-file-open={directory ? undefined : row.path} title={row.path}>
      <OpenArea
        className="workspace-change-chevron"
        data-workspace-repo-file-toggle={directory ? row.path : undefined}
        aria-label={directory ? `${row.expanded ? "Collapse" : "Expand"} ${row.name}` : ""}
        disabled={!directory}
      >
        {directory ? row.expanded ? "⌄" : "›" : ""}
      </OpenArea>
      <span className="workspace-file-icon" aria-hidden="true">{row.icon}</span>
      <span className="workspace-change-name" title={row.path}>{row.name}</span>
      {row.changed && row.additions ? <span className="workspace-change-add">+{row.additions}</span> : null}
      {row.changed && row.deletions ? <span className="workspace-change-del">-{row.deletions}</span> : null}
    </div>
  )
}

function WorkspaceCommitMenu({ actions }: { readonly actions: readonly WorkspaceCommitMenuActionView[] }): ReactElement {
  return (
    <div className="workspace-commit-menu" role="menu" aria-label="Workspace git actions">
      {actions.map((action) => (
        <Button
          type="button"
          role="menuitemradio"
          data-workspace-panel-select-git-action={action.action}
          aria-checked={action.selected ? "true" : "false"}
          disabled={action.disabled}
          key={action.action}
        >
          <span>{action.icon}</span>
          <span>{action.label}</span>
        </Button>
      ))}
    </div>
  )
}

function WorkspaceWorktreePicker({ picker }: { readonly picker: WorkspaceWorktreePickerView }): ReactElement {
  const activeDescendant = `workspace-panel-worktree-option-${picker.selectedIndex}`
  return (
    <div className="workspace-picker-overlay" data-workspace-panel-worktree-close>
      <div className="workspace-picker" role="dialog" aria-modal="true" aria-label="Select Worktree">
        <div className="workspace-picker-title">Select Worktree</div>
        <div
          className="workspace-picker-option-list"
          role="listbox"
          tabIndex={0}
          data-workspace-panel-worktree-list
          aria-label="Select Worktree"
          aria-activedescendant={activeDescendant}
        >
          {picker.options.map((option, index) => (
            <Button
              className={`workspace-picker-option-row ${index === picker.selectedIndex ? "selected" : ""}`.trim()}
              id={`workspace-panel-worktree-option-${index}`}
              type="button"
              role="option"
              data-workspace-panel-worktree-option={index}
              data-workspace-panel-worktree-value={option.id}
              aria-selected={index === picker.selectedIndex ? "true" : "false"}
              key={option.id}
            >
              <span className="workspace-picker-option-marker">{option.selected ? ">" : ""}</span>
              <span className="workspace-picker-option-label">{option.label}</span>
              <span className="workspace-picker-option-detail">{option.path}</span>
            </Button>
          ))}
        </div>
      </div>
    </div>
  )
}

function WorkspaceComparePicker({ picker }: { readonly picker: WorkspaceComparePickerView }): ReactElement {
  return (
    <div className="workspace-compare-overlay" data-workspace-compare-close>
      <div className="workspace-picker workspace-compare-dialog" role="dialog" aria-modal="true" aria-label="Compare against">
        <div className="workspace-picker-title">Compare against</div>
        <div className="workspace-picker-option-list workspace-compare-options" role="listbox" aria-label="Compare against">
          {picker.options.map((option) => (
            <Button
              className={`workspace-picker-option-row ${option.selected ? "selected" : ""}`.trim()}
              type="button"
              role="option"
              data-workspace-compare-ref={option.value}
              aria-selected={option.selected ? "true" : "false"}
              key={option.value}
            >
              <span className="workspace-picker-option-marker">{option.selected ? ">" : ""}</span>
              <span className="workspace-picker-option-label">{option.value}</span>
              <span className="workspace-picker-option-detail">{option.detail}</span>
            </Button>
          ))}
        </div>
        <label className="workspace-compare-custom">
          <Input className="terminal-inline-input" data-workspace-compare-custom key={`compare:${picker.customRef}`} defaultValue={picker.customRef} placeholder="branch, tag, or commit" />
          <Button type="button" data-workspace-compare-custom-set>Set</Button>
        </label>
      </div>
    </div>
  )
}

function WorkspaceActionDialog({ dialog }: { readonly dialog: WorkspaceActionDialogView }): ReactElement {
  return (
    <div className="workspace-action-overlay" data-workspace-action-close>
      <div className="workspace-action-dialog" role="dialog" aria-modal="true" aria-label={dialog.title}>
        <header>
          <strong>{dialog.title}</strong>
          <Button type="button" data-workspace-action-close aria-label={`Close ${dialog.title}`}>x</Button>
        </header>
        <div className="workspace-action-body">
          {dialog.kind === "create-worktree" ? <CreateWorktreeDialog dialog={dialog} /> : null}
          {dialog.kind === "delete-worktree" ? <DeleteWorktreeDialog dialog={dialog} /> : null}
          {dialog.message ? <div className="workspace-action-message" data-state={dialog.status}>{dialog.message}</div> : null}
        </div>
        <footer>
          <Button type="button" data-workspace-action-close>cancel</Button>
          <Button className={dialog.danger ? "danger" : ""} type="button" data-workspace-action-submit disabled={dialog.submitDisabled}>{dialog.submitText}</Button>
        </footer>
      </div>
    </div>
  )
}

function CreateWorktreeDialog({ dialog }: { readonly dialog: WorkspaceActionDialogView }): ReactElement {
  return (
    <>
      <div className="workspace-action-segment" role="group" aria-label="Worktree naming">
        <Button type="button" data-workspace-action-mode="auto" aria-pressed={dialog.createMode === "auto" ? "true" : "false"}>auto</Button>
        <Button type="button" data-workspace-action-mode="custom" aria-pressed={dialog.createMode === "custom" ? "true" : "false"}>custom</Button>
      </div>
      <label className="workspace-action-field">
        <span>base</span>
        <Input data-workspace-action-input="baseRefDraft" key={`base:${dialog.baseRefDraft}`} autoComplete="off" defaultValue={dialog.baseRefDraft} placeholder={dialog.basePlaceholder} />
      </label>
      {dialog.createMode === "custom" ? (
        <>
          <label className="workspace-action-field">
            <span>branch</span>
            <Input data-workspace-action-input="branchDraft" key={`branch:${dialog.branchDraft}`} autoComplete="off" defaultValue={dialog.branchDraft} placeholder="feature/worktree-name" />
          </label>
          <label className="workspace-action-field">
            <span>path</span>
            <Input data-workspace-action-input="pathDraft" key={`path:${dialog.pathDraft}`} autoComplete="off" defaultValue={dialog.pathDraft} placeholder="optional directory path" />
          </label>
        </>
      ) : <p className="workspace-action-note">Uses the same generated branch and directory convention as session creation.</p>}
    </>
  )
}

function DeleteWorktreeDialog({ dialog }: { readonly dialog: WorkspaceActionDialogView }): ReactElement {
  return (
    <>
      <div className="workspace-action-summary">
        <span>worktree</span>
        <strong title={dialog.selectedWorktreePath}>{dialog.selectedWorktreeLabel}</strong>
        <em>{dialog.selectedWorktreePath}</em>
      </div>
      {dialog.blockers.length ? (
        <div className="workspace-action-blockers">
          <strong>blocked by active runtime use</strong>
          {dialog.blockers.map((blocker) => <span key={blocker}>{blocker}</span>)}
        </div>
      ) : null}
      <label className="workspace-action-check">
        {/* ds-allowlist: type="checkbox" */}
        <Checkbox data-workspace-action-checkbox="forceDelete" key={`force:${dialog.selectedWorktreePath}:${dialog.forceDelete}`} defaultChecked={dialog.forceDelete} />
        <span>force git removal if the worktree has local changes</span>
      </label>
    </>
  )
}

function WorkspaceCommitMessage({ value, rows }: { readonly value: string; readonly rows: number }): ReactElement {
  const ref = useRef<HTMLTextAreaElement>(null)
  useUnfocusedAuthoritativeValue(ref, value)
  return <Textarea ref={ref} data-workspace-panel-commit-message rows={rows} placeholder="Commit message" aria-label="Commit message" defaultValue={value} />
}

function WorkspaceDirectoryInput({ value }: { readonly value: string }): ReactElement {
  const ref = useRef<HTMLInputElement>(null)
  useUnfocusedAuthoritativeValue(ref, value)
  return (
    <Input
      ref={ref}
      className="terminal-inline-input workspace-panel-value-input"
      data-workspace-panel-directory-input
      autoComplete="off"
      role="combobox"
      aria-autocomplete="list"
      aria-expanded="true"
      defaultValue={value}
      aria-label="Workspace directory"
    />
  )
}

function useUnfocusedAuthoritativeValue<T extends HTMLInputElement | HTMLTextAreaElement>(
  ref: { readonly current: T | null },
  value: string,
): void {
  useLayoutEffect(() => {
    const element = ref.current
    if (element && document.activeElement !== element && element.value !== value) {
      element.value = value
    }
  }, [ref, value])
}

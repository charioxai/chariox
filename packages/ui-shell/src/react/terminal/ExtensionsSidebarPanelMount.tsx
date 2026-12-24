// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { Checkbox } from "../../design-system/Checkbox.js"
import { memo, type ReactElement } from "react"
import { IconMinus, IconPlus, IconRefresh } from "@tabler/icons-react"
import { Button, Input, Select, Textarea, PanelShell } from "../../design-system/index.js"

import { WorkspaceFileViewer, type WorkspaceFileViewerView } from "./WorkspaceFileViewerMount.js"

type ExtensionsSidebarPanelFilter = "all" | "mcp" | "script" | "connector" | "app" | "granted"
type ExtensionsSidebarPanelItemKind = "mcp" | "script" | "connector" | "app"

type ExtensionsSidebarPanelAgentView = {
  readonly id: string
  readonly label: string
  readonly ref: string
  readonly detail: string
  readonly selected: boolean
}

type ExtensionsSidebarPanelBadgeView = {
  readonly state: "granted" | "plain" | "muted" | "warn"
  readonly label: string
  readonly title?: string
}

type ExtensionsSidebarPanelItemView = {
  readonly kind: ExtensionsSidebarPanelItemKind
  readonly name: string
  readonly description: string
  readonly selected: boolean
  readonly granted: boolean
  readonly actionBusy: boolean
  readonly grantTitle: string
  readonly revokeTitle: string
  readonly canGrant: boolean
  readonly canRevoke: boolean
  readonly badges: readonly ExtensionsSidebarPanelBadgeView[]
}

type ExtensionsSidebarPanelSectionView = {
  readonly kind: ExtensionsSidebarPanelItemKind
  readonly title: string
  readonly items: readonly ExtensionsSidebarPanelItemView[]
}

export type ExtensionsSidebarPanelDetailRowView = {
  readonly key: string
  readonly value: string
  readonly title?: string
}

export type ExtensionsSidebarPanelDetailView = {
  readonly kind: ExtensionsSidebarPanelItemKind
  readonly name: string
  readonly description: string
  readonly granted: boolean
  readonly action: "grant" | "revoke"
  readonly actionLabel: string
  readonly actionBusy: boolean
  readonly actionTitle: string
  readonly canAct: boolean
  readonly detailStatus: "idle" | "loading" | "ready" | "error"
  readonly detailMessage: string
  readonly badges: readonly ExtensionsSidebarPanelBadgeView[]
  readonly rows: readonly ExtensionsSidebarPanelDetailRowView[]
  readonly rawConfig: string
  readonly contentAction: {
    readonly label: string
    readonly title: string
  } | null
  readonly remoteExtension: {
    readonly agentRef: string
    readonly syncState: string
    readonly nextAction: string
    readonly canRetrySync: boolean
    readonly syncBusy: boolean
    readonly canLoadAudit: boolean
    readonly auditBusy: boolean
    readonly auditStatus: "idle" | "loading" | "ready" | "error"
    readonly auditSummary: string
    readonly auditMessage: string
  } | null
  readonly credentialSelector: {
    readonly visible: boolean
    readonly value: string
    readonly options: readonly { readonly id: string; readonly label: string }[]
  }
}

type ExtensionsSidebarPanelComposerView = {
  readonly kind: "mcp" | "connector"
  readonly busy: boolean
  readonly message: string
  readonly credentials: readonly { readonly id: string; readonly label: string }[]
  readonly adapters: readonly { readonly name: string; readonly label: string }[]
}

export type ExtensionsSidebarPanelView = {
  readonly sessionSelected: boolean
  readonly sessionLabel: string
  readonly composeLockReason: string | null
  readonly agents: readonly ExtensionsSidebarPanelAgentView[]
  readonly search: string
  readonly filter: ExtensionsSidebarPanelFilter
  readonly listMessage: string
  readonly filters: readonly {
    readonly key: ExtensionsSidebarPanelFilter
    readonly label: string
    readonly selected: boolean
  }[]
  readonly items: readonly ExtensionsSidebarPanelItemView[]
  readonly sections: readonly ExtensionsSidebarPanelSectionView[]
  readonly detail: ExtensionsSidebarPanelDetailView | null
  readonly composer: ExtensionsSidebarPanelComposerView | null
  readonly fileViewer: WorkspaceFileViewerView | null
}

export const ExtensionsSidebarPanel = memo(function ExtensionsSidebarPanel({ state }: { readonly state: ExtensionsSidebarPanelView }): ReactElement {
  const focusedAgent = state.agents.find((agent) => agent.selected) ?? null
  return (
    <PanelShell title="Extensions" headerClassName="extensions-panel-header" className="extensions-panel" data-extensions-panel>
      <section className="extensions-focused-agent" aria-label="Focused agent">
        <span>Focused agent</span>
        <strong title={focusedAgent ? extensionAgentTitle(focusedAgent, state.sessionLabel) : undefined}>
          {focusedAgent?.label ?? "No focused agent"}
        </strong>
        <small>{state.sessionLabel}</small>
      </section>
      <section className="extensions-panel-controls" aria-label="Extension controls">
        <Input key={state.search} data-extensions-search defaultValue={state.search} placeholder="Search extensions" autoComplete="off" />
        <Button className="workspace-panel-refresh extensions-refresh" type="button" data-extensions-refresh aria-label="Refresh extensions" title="Refresh extensions">
          <IconRefresh aria-hidden="true" size={14} stroke={2} />
        </Button>
      </section>
      <nav className="extensions-filters" aria-label="Filter extensions">
        {state.filters.map((filter) => (
          <Button
            type="button"
            data-extensions-filter={filter.key}
            aria-pressed={filter.selected ? "true" : "false"}
            key={filter.key}
          >
            {filter.label}
          </Button>
        ))}
      </nav>
      <section className="extensions-create-actions" aria-label="Create extensions">
        <h3>Install or create</h3>
        <Button
          type="button"
          data-extensions-compose="mcp"
          disabled={Boolean(state.composeLockReason)}
          title={state.composeLockReason ?? "Install a home-owned MCP definition"}
        >
          <IconPlus aria-hidden="true" size={14} stroke={2} /><span>MCP</span>
        </Button>
        <Button
          type="button"
          data-extensions-compose="connector"
          disabled={Boolean(state.composeLockReason)}
          title={state.composeLockReason ?? "Create a home-owned connector definition"}
        >
          <IconPlus aria-hidden="true" size={14} stroke={2} /><span>Connector</span>
        </Button>
      </section>
      <section className="extensions-panel-body" aria-label="Available extensions">
        {state.composer ? <ExtensionComposer composer={state.composer} /> : null}
        {state.items.length
          ? <div className="extensions-sections">{state.sections.map((section) => <ExtensionSection section={section} detail={state.detail?.kind === section.kind ? state.detail : null} key={section.kind} />)}</div>
          : <p className="drawer-empty">{state.listMessage}</p>}
      </section>
      {state.fileViewer ? <WorkspaceFileViewer state={state.fileViewer} /> : null}
    </PanelShell>
  )
})

function extensionAgentTitle(agent: ExtensionsSidebarPanelAgentView, sessionLabel: string): string {
  return [
    agent.ref,
    sessionLabel ? `session ${sessionLabel}` : null,
  ].filter(Boolean).join("; ")
}

function ExtensionComposer({ composer }: { readonly composer: ExtensionsSidebarPanelComposerView }): ReactElement {
  return (
    <form className="extension-composer" data-extensions-composer={composer.kind}>
      <header>
        <strong>{composer.kind === "connector" ? "Create Connector" : "Install MCP"}</strong>
        <Button type="button" data-extensions-compose-cancel>cancel</Button>
      </header>
      {composer.kind === "mcp" ? <McpComposerFields credentials={composer.credentials} /> : null}
      {composer.kind === "connector" ? <ConnectorComposerFields composer={composer} /> : null}
      {composer.message ? <p className="extensions-message" data-state="error">{composer.message}</p> : null}
      <Button type="submit" disabled={composer.busy} title={extensionComposerSubmitTitle(composer)}>{composer.busy ? "saving..." : "Save"}</Button>
    </form>
  )
}

function extensionComposerSubmitTitle(composer: ExtensionsSidebarPanelComposerView): string {
  if (composer.busy) {
    return "Home-owned extension save already in progress."
  }
  switch (composer.kind) {
    case "mcp":
      return "Install this home-owned MCP definition."
    case "connector":
      return "Create this home-owned connector definition."
  }
}

function McpComposerFields({ credentials }: { readonly credentials: ExtensionsSidebarPanelComposerView["credentials"] }): ReactElement {
  return (
    <>
      <label>Name<Input name="name" required placeholder="github-mcp" /></label>
      <label>Transport<Select name="transport" defaultValue="stdio"><option value="stdio">stdio command</option><option value="http">streamable HTTP</option></Select></label>
      <label>Command<Input name="command" placeholder="npx" /></label>
      <label>Args<Input data-chariox-observation-protected name="args" placeholder="-y @modelcontextprotocol/server-github" /></label>
      <label>HTTP URL<Input data-chariox-observation-protected name="url" placeholder="https://example.com/mcp" /></label>
      <label>Vault credential<Select name="credential"><option value="">none</option>{credentials.map((credential) => <option value={credential.id} key={credential.id}>{credential.label}</option>)}</Select></label>
      <label>Credential env<Input name="credentialEnv" placeholder="GITHUB_TOKEN" /></label>
      <label>Tool timeout<Input name="toolTimeoutSec" inputMode="numeric" placeholder="30" /></label>
      <label className="extension-inline">{/* ds-allowlist: type="checkbox" */}<Checkbox name="required" /> Required</label>
    </>
  )
}

function ConnectorComposerFields({ composer }: { readonly composer: ExtensionsSidebarPanelComposerView }): ReactElement {
  return (
    <>
      <label>Name<Input name="name" required placeholder="status-api" /></label>
      <label>Description<Input name="description" required placeholder="Read status from an HTTP API" /></label>
      <label>Adapter<Select name="adapter" defaultValue="http">{composer.adapters.map((adapter) => <option value={adapter.name} key={adapter.name}>{adapter.label}</option>)}</Select></label>
      <label>Operation<Input name="operation" defaultValue="call" /></label>
      <label>Operation description<Input name="operationDescription" placeholder="Call the API endpoint" /></label>
      <label>Method<Select name="method" defaultValue="GET"><option>GET</option><option>POST</option><option>PUT</option><option>PATCH</option><option>DELETE</option></Select></label>
      <label>Base URL<Input data-chariox-observation-protected name="baseUrl" required placeholder="https://api.example.com" /></label>
      <label>Path<Input data-chariox-observation-protected name="path" placeholder="/v1/items/${id}" /></label>
      <label>Headers JSON<Textarea data-chariox-observation-protected name="headers" rows={3} placeholder={'{"accept":"application/json"}'} /></label>
      <label>Query JSON<Textarea data-chariox-observation-protected name="query" rows={3} placeholder={'{"q":"${query}"}'} /></label>
      <label>Input schema JSON<Textarea name="inputSchema" rows={5} placeholder={'{"type":"object","properties":{},"additionalProperties":true}'} /></label>
      <label>Safety<Select name="safety" defaultValue="read"><option value="read">read</option><option value="write">write</option><option value="destructive">destructive</option></Select></label>
      <label className="extension-inline">{/* ds-allowlist: type="checkbox" */}<Checkbox name="credentialRequired" /> Requires credential</label>
    </>
  )
}

const ExtensionSection = memo(function ExtensionSection({ section, detail }: {
  readonly section: ExtensionsSidebarPanelSectionView
  readonly detail: ExtensionsSidebarPanelDetailView | null
}): ReactElement {
  return (
    <section className="extension-section" data-extensions-section={section.kind}>
      <header>
        <h3>{section.title}</h3>
        <span>{section.items.length}</span>
      </header>
      <div className="extension-section-list">
        {section.items.length ? section.items.map((item) => (
          <ExtensionRow
            item={item}
            detail={item.selected && detail?.kind === item.kind && detail.name === item.name ? detail : null}
            key={`${item.kind}:${item.name}`}
          />
        )) : <p className="extensions-message">none</p>}
      </div>
    </section>
  )
})

const ExtensionRow = memo(function ExtensionRow({ item, detail }: {
  readonly item: ExtensionsSidebarPanelItemView
  readonly detail: ExtensionsSidebarPanelDetailView | null
}): ReactElement {
  return (
    <div
      className={`extension-row ${item.selected ? "selected" : ""}`.trim()}
      aria-busy={detail?.detailStatus === "loading" ? "true" : undefined}
    >
      <Button
        type="button"
        className="extension-row-select"
        data-extensions-select-kind={item.kind}
        data-extensions-select-name={item.name}
        aria-current={item.selected ? "true" : "false"}
      >
        <span className="extension-row-kind">{extensionKindAbbreviation(item.kind)}</span>
        <span className="extension-row-main">
          <strong className="extension-row-name">{item.name}</strong>
          <span>{item.description}</span>
        </span>
      </Button>
      <span className="extension-row-actions" aria-label={`${item.name} extension grant controls`}>
        <Button
          type="button"
          data-extensions-action="grant"
          data-extensions-action-kind={item.kind}
          data-extensions-action-name={item.name}
          disabled={!item.canGrant}
          title={item.grantTitle}
          aria-label={`Grant ${item.name} to focused agent`}
        >
          <IconPlus aria-hidden="true" size={13} stroke={2} />
        </Button>
        <Button
          type="button"
          data-extensions-action="revoke"
          data-extensions-action-kind={item.kind}
          data-extensions-action-name={item.name}
          disabled={!item.canRevoke}
          title={item.revokeTitle}
          aria-label={`Revoke ${item.name} from focused agent`}
        >
          <IconMinus aria-hidden="true" size={13} stroke={2} />
        </Button>
      </span>
      {detail ? <ExtensionDetail detail={detail} /> : null}
    </div>
  )
})

type DetailRowSummary = {
  readonly primaryRows: readonly ExtensionsSidebarPanelDetailRowView[]
  readonly auditRows: readonly ExtensionsSidebarPanelDetailRowView[]
  readonly runtime: ExtensionsSidebarPanelDetailRowView | undefined
  readonly boundary: ExtensionsSidebarPanelDetailRowView | undefined
  readonly placement: string
  readonly authority: string
  readonly definition: string
  readonly execution: string
}

function summarizeDetailRows(rows: readonly ExtensionsSidebarPanelDetailRowView[]): DetailRowSummary {
  const primaryRows: ExtensionsSidebarPanelDetailRowView[] = []
  const auditRows: ExtensionsSidebarPanelDetailRowView[] = []
  let runtime: ExtensionsSidebarPanelDetailRowView | undefined
  let boundary: ExtensionsSidebarPanelDetailRowView | undefined
  let placementRow: ExtensionsSidebarPanelDetailRowView | undefined
  let authorityRow: ExtensionsSidebarPanelDetailRowView | undefined
  let definitionRow: ExtensionsSidebarPanelDetailRowView | undefined
  let executionRow: ExtensionsSidebarPanelDetailRowView | undefined
  for (const row of rows) {
    const key = row.key
    if (key === "audit" || key.startsWith("audit ")) {
      auditRows.push(row)
      continue
    }
    primaryRows.push(row)
    if (!runtime && key === "runtime") runtime = row
    else if (!boundary && key === "authority boundary") boundary = row
    else if (!placementRow && key === "placement") placementRow = row
    else if (!authorityRow && key === "authority") authorityRow = row
    else if (!definitionRow && key === "definition") definitionRow = row
    else if (!executionRow && key === "execution") executionRow = row
  }
  const placement = placementRow?.value ?? "unknown"
  const fallback = extensionPlacementFallback(placement)
  return {
    primaryRows,
    auditRows,
    runtime,
    boundary,
    placement,
    authority: authorityRow?.value ?? fallback,
    definition: definitionRow?.value ?? fallback,
    execution: executionRow?.value ?? fallback,
  }
}

const ExtensionDetail = memo(function ExtensionDetail({ detail }: { readonly detail: ExtensionsSidebarPanelDetailView }): ReactElement {
  const summary = summarizeDetailRows(detail.rows)
  const { primaryRows, auditRows } = summary
  return (
    <div className="extensions-detail">
      <article className="extension-detail-card" data-extensions-detail-kind={detail.kind} data-extensions-detail-name={detail.name}>
        {detail.description ? <p>{detail.description}</p> : null}
        <ExtensionRuntimeSummary summary={summary} />
        <div className="extension-detail-actions">
          <Button
            type="button"
            data-extensions-action={detail.action}
            data-extensions-action-kind={detail.kind}
            data-extensions-action-name={detail.name}
            disabled={!detail.canAct}
            title={detail.actionTitle}
          >
            {detail.actionBusy ? "working..." : detail.actionLabel}
          </Button>
          {detail.remoteExtension?.canRetrySync ? (
            <Button
              type="button"
              data-extensions-sync-retry={detail.remoteExtension.agentRef}
              disabled={detail.remoteExtension.syncBusy}
              title={detail.remoteExtension.syncBusy
                ? "Remote extension manifest retry already in progress."
                : "Retry the worker manifest update; home remains authoritative for stale or revoked tools."}
            >
              {detail.remoteExtension.syncBusy ? "syncing..." : "retry sync"}
            </Button>
          ) : null}
          {detail.remoteExtension?.canLoadAudit ? (
            <Button
              type="button"
              data-extensions-audit={detail.remoteExtension.agentRef}
              disabled={detail.remoteExtension.auditBusy}
              title={detail.remoteExtension.auditBusy
                ? "Home extension audit is already loading."
                : "Load home-owned extension audit events for this remote agent."}
            >
              {detail.remoteExtension.auditBusy ? "loading audit..." : "audit"}
            </Button>
          ) : null}
          {detail.contentAction ? (
            <Button
              type="button"
              data-extensions-view-content-kind={detail.kind}
              data-extensions-view-content-name={detail.name}
              title={detail.contentAction.title}
            >
              {detail.contentAction.label}
            </Button>
          ) : null}
        </div>
        {detail.remoteExtension?.nextAction ? (
          <p className="extensions-message" data-state="warn" data-remote-extension-next-action={detail.remoteExtension.syncState}>
            <span>{remoteExtensionWebRecovery(detail.remoteExtension)}</span>
            next: {detail.remoteExtension.nextAction}
          </p>
        ) : null}
        {detail.remoteExtension?.auditSummary ? (
          <p className="extensions-message" data-state={detail.remoteExtension.auditStatus === "error" ? "error" : detail.remoteExtension.auditStatus === "loading" ? "loading" : "ready"} data-remote-extension-audit-state={detail.remoteExtension.auditStatus}>
            audit: {detail.remoteExtension.auditSummary}
          </p>
        ) : null}
        {detail.remoteExtension?.auditMessage ? <p className="extensions-message" data-state={detail.remoteExtension.auditBusy ? "loading" : "error"}>{detail.remoteExtension.auditMessage}</p> : null}
        {detail.credentialSelector.visible ? (
          <label className="extension-grant-credential">
            Credential
            <Select data-extensions-grant-credential defaultValue={detail.credentialSelector.value}>
              <option value="">select credential</option>
              {detail.credentialSelector.options.map((credential) => <option value={credential.id} key={credential.id}>{credential.label}</option>)}
            </Select>
          </label>
        ) : null}
        {detail.detailStatus === "ready" && detail.detailMessage ? <p className="extensions-message" data-state="ready">{detail.detailMessage}</p> : null}
        {detail.detailStatus === "error" ? <p className="extensions-message" data-state="error">{detail.detailMessage || "detail unavailable"}</p> : null}
        {primaryRows.length || detail.rawConfig ? (
          <details className="extension-config">
            <summary>Technical details</summary>
            {primaryRows.length ? (
              <dl className="extension-detail-grid" data-chariox-observation-protected>
                {primaryRows.map((row) => (
                  <div key={row.key}>
                    <dt>{row.key}</dt>
                    <dd title={row.title}>{row.value}</dd>
                  </div>
                ))}
              </dl>
            ) : null}
            {detail.rawConfig ? <pre data-chariox-observation-protected>{detail.rawConfig}</pre> : null}
          </details>
        ) : null}
        {auditRows.length ? (
          <section className="extension-audit-log" aria-label="Home extension audit events">
            <h4>Home audit</h4>
            <dl>
              {auditRows.map((row) => (
                <div key={row.key}>
                  <dt>{row.key}</dt>
                  <dd title={row.title}>{row.value}</dd>
                </div>
              ))}
            </dl>
          </section>
        ) : null}
      </article>
    </div>
  )
})

function ExtensionRuntimeSummary({ summary }: { readonly summary: DetailRowSummary }): ReactElement | null {
  const { runtime, boundary, placement, authority, definition, execution } = summary
  if (!runtime && !boundary) {
    return null
  }
  return (
    <section className="extension-runtime-summary" data-extension-runtime-summary={placement}>
      <div>
        <span>placement</span>
        <strong>{placement}</strong>
      </div>
      <div>
        <span>runtime</span>
        <strong title={runtime?.title}>{runtime?.value ?? "unknown"}</strong>
      </div>
      <dl data-extension-runtime-boundary>
        <div>
          <dt>authority</dt>
          <dd>{authority}</dd>
        </div>
        <div>
          <dt>definition</dt>
          <dd>{definition}</dd>
        </div>
        <div>
          <dt>execution</dt>
          <dd>{execution}</dd>
        </div>
      </dl>
      {boundary ? (
        <p title={boundary.title}>{boundary.value}</p>
      ) : null}
    </section>
  )
}

function extensionPlacementFallback(placement: string): string {
  if (placement === "home-proxy") return "home"
  if (placement === "worker-local") return "worker"
  return "unknown"
}

function remoteExtensionWebRecovery(remoteExtension: NonNullable<ExtensionsSidebarPanelDetailView["remoteExtension"]>): string {
  const controls = [
    remoteExtension.canRetrySync ? "retry sync" : null,
    remoteExtension.canLoadAudit ? "audit" : null,
  ].filter((control): control is string => Boolean(control)).join(" and ")
  const action = controls ? `use ${controls}` : "inspect this agent"
  return `web: ${action} in this panel; home blocks stale home-proxy calls until the worker manifest settles. `
}

function extensionKindAbbreviation(kind: ExtensionsSidebarPanelItemKind): string {
  return kind === "mcp" ? "MCP" : kind === "script" ? "SCR" : kind === "app" ? "APP" : "CON"
}

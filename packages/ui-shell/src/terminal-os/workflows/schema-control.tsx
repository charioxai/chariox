// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionControl } from "../action-control.js"
import { DetailsMenu } from "../details-menu.js"
import { reportUiError } from "../ui-error.js"
import { formatRollbackReason } from "../data/use-action.js"
import { workflowRefusal } from "../data/workflow-refusals.js"
// Port of workflow-schema-ui.js: the prototype's Existing / New / Import controls.
import { memo, useMemo, useState } from "react"
import type { RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { parseWorkflowSchemaJsonc } from "../../workflows/schema-jsonc.js"
import { validateWorkflowPayloadDraft7, validateWorkflowSchemaDraft7 } from "../../workflows/workflow-schema-validation.js"
import { workflowAlias } from "./workflow-alias.js"
import { Icon } from "../icon.js"
import type { WorkflowSession } from "../data/workflow-session.js"

const schemaTemplate = `{
  "$schema": "http://json-schema.org/draft-07/schema#",
  // Fields produced by this workflow node.
  "type": "object",
  "required": ["summary"],
  "properties": { "summary": { "type": "string" } },
  "additionalProperties": false
}`

export const SchemaControl = memo(function SchemaControl({ workflow, label, assigned, controller, assign, notify }: {
  readonly workflow: RuntimeWorkflowSummary; readonly label: string; readonly assigned: string | null | undefined; readonly controller: WorkflowSession; readonly assign: (id: string | null) => Promise<void>; readonly notify: (notice: string | null, error?: boolean) => void
}) {
  const [mode, setMode] = useState("existing")
  const [editing, setEditing] = useState(false)
  const [name, setName] = useState("")
  const [description, setDescription] = useState("")
  const [source, setSource] = useState(schemaTemplate)
  const [loaded, setLoaded] = useState(false)
  const [busy, setBusy] = useState(false)
  const [testResult, setTestResult] = useState("")
  const selected = useMemo(() => workflow.schemas?.find(schema => schema.id === assigned), [workflow.schemas, assigned])
  const formattedSelectedSchema = useMemo(() => selected ? JSON.stringify(selected.schema, null, 2) : "", [selected])
  const usedSchemaIds = useMemo(() => {
    const ids = new Set<string>()
    if (workflow.run_output_schema_ref) ids.add(workflow.run_output_schema_ref)
    if (workflow.nodes) {
      for (const node of workflow.nodes) {
        const ref = node.intermediate_output_schema_ref
        if (ref) ids.add(ref)
      }
    }
    if (workflow.edges) {
      for (const edge of workflow.edges) {
        const ref = edge.handoff_schema_ref
        if (ref) ids.add(ref)
      }
    }
    return ids
  }, [workflow.run_output_schema_ref, workflow.nodes, workflow.edges])
  const act = async (action: () => Promise<unknown>) => {
    if (busy) return
    setBusy(true); notify(null)
    try { await action() } catch (error) { reportUiError("workflow.schema", error); notify(formatRollbackReason("Couldn’t update this schema", workflowRefusal(error)), true) }
    finally { setBusy(false) }
  }
  // One check serves the Save buttons (disabled while it fails) and Save itself, so a draft that cannot be saved never needs a sentence.
  const needsDraftValidation = mode === "new" || editing || (mode === "import" && loaded)
  const draft = useMemo((): { readonly alias: string; readonly schema: unknown } | null => {
    if (!needsDraftValidation) return null
    try {
      const alias = workflowAlias(mode === "import" ? name.trim().toLowerCase().replace(/[^a-z0-9_-]+/g, "-") : name)
      const parsed = parseWorkflowSchemaJsonc(source)
      if (!parsed.ok || !validateWorkflowSchemaDraft7(parsed.value).ok) return null
      return { alias, schema: parsed.value }
    } catch { return null }
  }, [needsDraftValidation, mode, name, source])
  const saveable = draft !== null
  const save = () => void act(async () => {
    const checked = draft
    if (!checked) return
    const { alias, schema } = checked
    const id = editing && selected ? selected.id : crypto.randomUUID()
    await controller.design(editing && selected ? { kind: "schema_update", workflow_id: workflow.id, schema_id: id, patch: { alias, description: description.trim() || null, schema } } : { kind: "schema_add", workflow_id: workflow.id, schema: { id, alias, description: description.trim() || null, schema } })
    try { await assign(id) } catch (error) { throw new Error(`The schema was saved but could not be assigned. Select it from Existing to try again. ${error instanceof Error ? error.message : String(error)}`) }
    setMode("existing"); setEditing(false); notify("Schema saved and assigned")
  })
  const select = (id: string | null, button: HTMLButtonElement) => {
    setEditing(false); setTestResult("")
    const picker = button.closest("details")
    if (picker) picker.open = false
    void act(() => assign(id))
  }
  return <section className="workflow-node-schema" aria-label={label}>
    <header>{label}</header>
    <nav className="workflow-settings-tabs" role="tablist" aria-label={`${label} source`} onKeyDown={event => {
      if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return
      event.preventDefault(); event.stopPropagation()
      const tabs = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>("[role='tab']")), index = tabs.indexOf(event.currentTarget.ownerDocument.activeElement as HTMLButtonElement)
      const next = event.key === "Home" ? 0 : event.key === "End" ? tabs.length - 1 : (index + (event.key === "ArrowRight" ? 1 : -1) + tabs.length) % tabs.length
      tabs[next]?.click(); tabs[next]?.focus()
    }}>{[["existing", "Existing"], ["new", "New"], ["import", "Import"]].map(([id, text]) => <ActionControl key={id} action="workflow.schema"><button type="button" role="tab" className={mode === id ? "active" : ""} aria-selected={mode === id} tabIndex={mode === id ? 0 : -1} disabled={busy} onClick={() => { setMode(id!); setEditing(false); setLoaded(false); setTestResult(""); notify(null); if (id === "new") { setName(""); setDescription(""); setSource(schemaTemplate) } }}><span>{text}</span></button></ActionControl>)}</nav>
    {mode === "existing" ? <DetailsMenu className="workflow-node-schema-picker"><summary className="button-secondary"><span>{selected?.alias || selected?.id || "None"}</span><Icon name="chevron" /></summary><div className="agent-option-choices" role="listbox" aria-label={`${label} schemas`}><ActionControl action="workflow.schema"><button type="button" className="agent-option-choice" role="option" aria-selected={!selected} disabled={busy} onClick={event => select(null, event.currentTarget)}>None</button></ActionControl>{workflow.schemas?.map(schema => <div key={schema.id} className="workflow-node-schema-option"><ActionControl action="workflow.schema"><button type="button" className="agent-option-choice" role="option" aria-selected={selected?.id === schema.id} disabled={busy} onClick={event => select(schema.id, event.currentTarget)}><span>{schema.alias || schema.id}</span></button></ActionControl><ActionControl action="workflow.schema"><button type="button" className="pane-action" disabled={busy || usedSchemaIds.has(schema.id)} aria-label={`Delete ${schema.alias || schema.id} schema`} onClick={() => void act(() => controller.design({ kind: "schema_remove", workflow_id: workflow.id, schema_id: schema.id }))}><Icon name="trash" /></button></ActionControl></div>)}</div></DetailsMenu> : null}
    {mode === "new" || editing ? <>
      <label className="workflow-inspector-text"><span>Name</span><input className="ui-input" value={name} onChange={event => setName(event.target.value)} /></label>
      <label className="workflow-inspector-text"><span>Description</span><input className="ui-input" value={description} placeholder="Optional" onChange={event => setDescription(event.target.value)} /></label>
      <label className="workflow-inspector-text"><span>Schema JSONC</span><textarea className="ui-textarea" rows={8} spellCheck={false} value={source} onChange={event => setSource(event.target.value)} /></label>
    </> : null}
    {mode === "import" ? <><label className="workflow-inspector-text"><span>JSON file</span><input type="file" accept=".json,.jsonc,application/json" disabled={busy} onChange={event => { const file = event.target.files?.[0]; if (file) void act(async () => { if (file.size > 1024 * 1024) throw new Error("Choose a schema file smaller than 1 MB."); const text = await file.text(); setSource(text); setName(file.name.replace(/\.jsonc?$/i, "")); setDescription(""); setLoaded(true); notify("Schema loaded locally. Save and assign to use it.") }) }} /></label>{loaded ? <pre>{source}</pre> : null}</> : null}
    {mode === "new" || mode === "import" && loaded ? <div className="workflow-node-field-actions"><ActionControl action="workflow.schema"><button type="button" className="button-inverted" disabled={busy || !saveable} onClick={save}>Save and assign</button></ActionControl></div> : null}
    {mode === "existing" && selected ? <><div className="workflow-node-field-actions"><ActionControl action="workflow.schema"><button type="button" className="button-secondary" disabled={editing || busy} onClick={() => { setName(selected.alias || selected.id); setDescription(selected.description || ""); setSource(formattedSelectedSchema); setEditing(true) }}>Edit</button></ActionControl><ActionControl action="workflow.schema"><button type="button" className="button-inverted" disabled={!editing || busy || !saveable} onClick={save}>Save changes</button></ActionControl><ActionControl action="workflow.schema"><button type="button" className="button-secondary" disabled={!editing || busy} onClick={() => setEditing(false)}>Cancel</button></ActionControl></div>{!editing ? <pre>{formattedSelectedSchema}</pre> : null}</> : null}
    {selected || mode === "new" || loaded ? <div className="workflow-node-schema-test"><span>Test payload</span><ActionControl action="workflow.schema"><button type="button" className="button-secondary button-compact" aria-label="Validate test payload" onClick={() => {
      const parsed = mode !== "existing" || editing ? parseWorkflowSchemaJsonc(source) : { ok: true as const, value: selected?.schema }
      notify(null)
      if (!parsed.ok) { reportUiError("workflow.schema", parsed.message); setTestResult(parsed.message); return }
      const result = validateWorkflowPayloadDraft7(parsed.value, sampleValue(parsed.value))
      setTestResult(result.ok ? "Sample matches schema" : result.message)
    }}><Icon name="play" /></button></ActionControl></div> : null}
    {testResult ? <p className="workflow-settings-muted" role="status">{testResult}</p> : null}
  </section>
})

function sampleValue(schema: unknown, depth = 0): unknown {
  if (!schema || typeof schema !== "object" || depth > 20) return null
  const value = schema as { type?: unknown; default?: unknown; const?: unknown; minimum?: number; enum?: unknown[]; items?: unknown; properties?: Record<string, unknown> }
  if (Object.hasOwn(value, "const")) return value.const
  if (value.enum?.length) return value.enum[0]
  if (value.default !== undefined) return value.default
  const type = Array.isArray(value.type) ? value.type.find(type => type !== "null") : value.type
  if (type === "object" || value.properties) return Object.fromEntries(Object.entries(value.properties ?? {}).map(([key, child]) => [key, sampleValue(child, depth + 1)]))
  if (type === "array") return []
  if (type === "number" || type === "integer") return value.minimum ?? 0
  if (type === "boolean") return true
  if (type === "null") return null
  return "Example output"
}

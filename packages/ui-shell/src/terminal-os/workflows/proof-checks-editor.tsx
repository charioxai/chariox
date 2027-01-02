// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Plain-language editor for deterministic step proof checks (Row 3019, Draft 1).
import { memo, useEffect, useState } from "react"
import type {
  WorkflowProofCheck,
  WorkflowProofFieldSelector,
  WorkflowProofNumberComparison,
  WorkflowProofRunValue,
} from "@chariox/kernel-transport/runtime-types"
import { ActionControl } from "../action-control.js"
import { Icon } from "../icon.js"

type ProofCheckKind = WorkflowProofCheck["kind"]

const CHECK_KIND_LABELS: readonly (readonly [ProofCheckKind, string])[] = [
  ["file_exists", "File exists"],
  ["file_contains", "File contains text"],
  ["file_number", "Number in file"],
  ["field_equals_run_value", "Field matches this run"],
  ["fields_differ", "Two fields differ"],
]

const COMPARISON_LABELS: readonly (readonly [WorkflowProofNumberComparison, string])[] = [
  ["eq", "is equal to"],
  ["ne", "is not equal to"],
  ["lt", "is less than"],
  ["le", "is at most"],
  ["gt", "is greater than"],
  ["ge", "is at least"],
]

function defaultCheck(kind: ProofCheckKind): WorkflowProofCheck {
  switch (kind) {
    case "file_exists":
      return { kind: "file_exists", label: "", path: "", require_fresh: true, referenced_extensions: [] }
    case "file_contains":
      return { kind: "file_contains", label: "", path: "", contains: [""], require_fresh: true }
    case "file_number":
      return {
        kind: "file_number",
        label: "",
        path: "",
        selector: { kind: "json_pointer", pointer: "/errors" },
        comparison: "eq",
        expected: "0",
        require_fresh: true,
      }
    case "field_equals_run_value":
      return {
        kind: "field_equals_run_value",
        label: "",
        path: "",
        selector: { kind: "json_pointer", pointer: "/commit" },
        run_value: { kind: "input_field", selector: { kind: "key", key: "commit" } },
        require_fresh: true,
      }
    case "fields_differ":
      return {
        kind: "fields_differ",
        label: "",
        path: "",
        first: { kind: "json_pointer", pointer: "/author" },
        second_path: null,
        second: { kind: "json_pointer", pointer: "/reviewer" },
        require_fresh: true,
      }
  }
}

function selectorValue(selector: WorkflowProofFieldSelector): string {
  return selector.kind === "json_pointer" ? selector.pointer : selector.key
}

function setSelectorKind(kind: WorkflowProofFieldSelector["kind"]): WorkflowProofFieldSelector {
  return kind === "json_pointer"
    ? { kind: "json_pointer", pointer: "/" }
    : { kind: "key", key: "" }
}

function updateSelectorValue(
  selector: WorkflowProofFieldSelector,
  value: string,
): WorkflowProofFieldSelector {
  return selector.kind === "json_pointer"
    ? { kind: "json_pointer", pointer: value }
    : { kind: "key", key: value }
}

type DraftEntry = {
  readonly check: WorkflowProofCheck
  readonly extensionsDraft: string
}

function toDraftEntry(check: WorkflowProofCheck): DraftEntry {
  return {
    check,
    extensionsDraft: check.kind === "file_exists" ? (check.referenced_extensions ?? []).join(", ") : "",
  }
}

function sanitizeChecks(drafts: readonly DraftEntry[]): {
  readonly checks: WorkflowProofCheck[]
  readonly error: string | null
} {
  const checks: WorkflowProofCheck[] = []
  for (let i = 0; i < drafts.length; i += 1) {
    const entry = drafts[i]!
    const item = entry.check
    const label = item.label?.trim() ? item.label.trim() : null
    const path = item.path.trim()
    if (!path) return { checks: [], error: `Check ${i + 1} needs a file path inside the Room folder.` }
    const require_fresh = item.require_fresh !== false
    switch (item.kind) {
      case "file_exists": {
        const exts = entry.extensionsDraft
          .split(",")
          .map(ext => ext.trim())
          .filter(Boolean)
        checks.push({
          kind: "file_exists",
          ...(label ? { label } : {}),
          path,
          require_fresh,
          ...(exts.length ? { referenced_extensions: exts } : {}),
        })
        break
      }
      case "file_contains": {
        const lines = item.contains.map(line => line.trim()).filter(Boolean)
        if (!lines.length) {
          return { checks: [], error: `Check ${i + 1} needs at least one required text line.` }
        }
        checks.push({
          kind: "file_contains",
          ...(label ? { label } : {}),
          path,
          contains: lines,
          require_fresh,
        })
        break
      }
      case "file_number": {
        const expected = item.expected.trim()
        const parsed = Number(expected)
        if (!expected || !Number.isFinite(parsed)) {
          return { checks: [], error: `Check ${i + 1} needs a valid target number.` }
        }
        const err = validateSelector(item.selector, i + 1, "field")
        if (err) return { checks: [], error: err }
        checks.push({
          kind: "file_number",
          ...(label ? { label } : {}),
          path,
          selector: item.selector,
          comparison: item.comparison,
          expected,
          require_fresh,
        })
        break
      }
      case "field_equals_run_value": {
        const err = validateSelector(item.selector, i + 1, "file field")
        if (err) return { checks: [], error: err }
        if (item.run_value.kind === "input_field") {
          const runErr = validateSelector(item.run_value.selector, i + 1, "run input field")
          if (runErr) return { checks: [], error: runErr }
        }
        checks.push({
          kind: "field_equals_run_value",
          ...(label ? { label } : {}),
          path,
          selector: item.selector,
          run_value: item.run_value,
          require_fresh,
        })
        break
      }
      case "fields_differ": {
        const err1 = validateSelector(item.first, i + 1, "first field")
        if (err1) return { checks: [], error: err1 }
        const err2 = validateSelector(item.second, i + 1, "second field")
        if (err2) return { checks: [], error: err2 }
        const secondPath = item.second_path?.trim() ? item.second_path.trim() : null
        checks.push({
          kind: "fields_differ",
          ...(label ? { label } : {}),
          path,
          first: item.first,
          ...(secondPath ? { second_path: secondPath } : {}),
          second: item.second,
          require_fresh,
        })
        break
      }
    }
  }
  return { checks, error: null }
}

function validateSelector(
  selector: WorkflowProofFieldSelector,
  checkNumber: number,
  name: string,
): string | null {
  if (selector.kind === "json_pointer") {
    if (!selector.pointer.trim().startsWith("/")) {
      return `Check ${checkNumber} ${name} JSON path must start with /.`
    }
    return null
  }
  if (!selector.key.trim()) {
    return `Check ${checkNumber} ${name} key cannot be empty.`
  }
  return null
}

function SelectorFields({
  title,
  selector,
  onChange,
}: {
  readonly title: string
  readonly selector: WorkflowProofFieldSelector
  readonly onChange: (next: WorkflowProofFieldSelector) => void
}) {
  return <div className="workflow-proof-selector-row">
    <label className="workflow-inspector-text">
      <span>{title} lookup</span>
      <select
        className="ui-select"
        value={selector.kind}
        onChange={event => onChange(setSelectorKind(event.target.value as WorkflowProofFieldSelector["kind"]))}
      >
        <option value="json_pointer">JSON path</option>
        <option value="key">Key name</option>
      </select>
    </label>
    <label className="workflow-inspector-text">
      <span>{selector.kind === "json_pointer" ? "JSON path" : "Key name"}</span>
      <input
        className="ui-input"
        value={selectorValue(selector)}
        placeholder={selector.kind === "json_pointer" ? "/commit" : "commit"}
        onChange={event => onChange(updateSelectorValue(selector, event.target.value))}
      />
    </label>
  </div>
}

export const ProofChecksEditor = memo(function ProofChecksEditor({
  nodeId,
  checks,
  busy,
  onSave,
}: {
  readonly nodeId: string
  readonly checks: readonly WorkflowProofCheck[] | null | undefined
  readonly busy: boolean
  readonly onSave: (next: readonly WorkflowProofCheck[]) => void
}) {
  const [drafts, setDrafts] = useState<DraftEntry[]>(() => (checks ?? []).map(toDraftEntry))
  const [validationError, setValidationError] = useState<string | null>(null)
  const serialized = JSON.stringify(checks ?? [])

  useEffect(() => {
    setDrafts((checks ?? []).map(toDraftEntry))
    setValidationError(null)
  }, [nodeId, serialized])

  const updateAt = (index: number, next: WorkflowProofCheck, extensionsDraft?: string) => {
    setValidationError(null)
    setDrafts(current => current.map((entry, i) => (
      i === index
        ? { check: next, extensionsDraft: extensionsDraft ?? entry.extensionsDraft }
        : entry
    )))
  }

  const removeAt = (index: number) => {
    setValidationError(null)
    setDrafts(current => current.filter((_, i) => i !== index))
  }

  const addCheck = () => {
    setValidationError(null)
    setDrafts(current => [...current, toDraftEntry(defaultCheck("file_exists"))])
  }

  const save = () => {
    const result = sanitizeChecks(drafts)
    if (result.error) {
      setValidationError(result.error)
      return
    }
    setValidationError(null)
    onSave(result.checks)
  }

  return <section className="workflow-node-proof-checks" data-workflow-proof-checks aria-label="Proof checks">
    <header className="workflow-proof-header">
      <div>
        <h4>Proof checks</h4>
        <p>Checks that must pass in the Room folder before this step can finish or hand off.</p>
      </div>
      <ActionControl action="workflow.node">
        <button type="button" className="button-secondary button-compact" disabled={busy || drafts.length >= 32} onClick={addCheck}>
          <Icon name="plus" />
          <span>Add check</span>
        </button>
      </ActionControl>
    </header>
    {drafts.length === 0 ? <p className="workflow-proof-empty">No proof checks yet. This step finishes as soon as its agent completes.</p> : <div className="workflow-proof-list">
      {drafts.map((entry, index) => {
        const item = entry.check
        return <article key={index} className="workflow-proof-card" data-proof-check-index={index}>
        <header className="workflow-proof-card-header">
          <span>Check {index + 1}</span>
          <ActionControl action="workflow.node">
            <button type="button" className="button-danger button-compact" disabled={busy} onClick={() => removeAt(index)} aria-label={`Remove check ${index + 1}`}>
              <Icon name="trash" />
              <span>Remove</span>
            </button>
          </ActionControl>
        </header>
        <label className="workflow-inspector-text">
          <span>Check name (optional)</span>
          <input
            className="ui-input"
            value={item.label ?? ""}
            placeholder="e.g. QA report ready"
            onChange={event => updateAt(index, { ...item, label: event.target.value })}
          />
        </label>
        <label className="workflow-inspector-text">
          <span>What to check</span>
          <select
            className="ui-select"
            value={item.kind}
            onChange={event => {
              const nextKind = event.target.value as ProofCheckKind
              const fresh = defaultCheck(nextKind)
              updateAt(index, { ...fresh, label: item.label ?? "", path: item.path }, "")
            }}
          >
            {CHECK_KIND_LABELS.map(([value, label]) => <option key={value} value={value}>{label}</option>)}
          </select>
        </label>
        <label className="workflow-inspector-text">
          <span>File in Room folder</span>
          <input
            className="ui-input"
            value={item.path}
            placeholder="e.g. qa-runs/report.md"
            onChange={event => updateAt(index, { ...item, path: event.target.value })}
          />
        </label>
        {item.kind === "file_exists" ? <label className="workflow-inspector-text">
          <span>Also check files named inside (optional extensions, comma-separated)</span>
          <input
            className="ui-input"
            value={entry.extensionsDraft}
            placeholder="e.g. .png, .jpg"
            onChange={event => updateAt(index, item, event.target.value)}
          />
        </label> : null}
        {item.kind === "file_contains" ? <label className="workflow-inspector-text">
          <span>Required text (one per line)</span>
          <textarea
            className="ui-textarea"
            rows={3}
            value={item.contains.join("\n")}
            placeholder={"Task 1\nTask 2\nTask 3"}
            onChange={event => updateAt(index, { ...item, contains: event.target.value.split("\n") })}
          />
        </label> : null}
        {item.kind === "file_number" ? <>
          <SelectorFields
            title="Number"
            selector={item.selector}
            onChange={selector => updateAt(index, { ...item, selector })}
          />
          <div className="workflow-proof-selector-row">
            <label className="workflow-inspector-text">
              <span>Condition</span>
              <select
                className="ui-select"
                value={item.comparison}
                onChange={event => updateAt(index, { ...item, comparison: event.target.value as WorkflowProofNumberComparison })}
              >
                {COMPARISON_LABELS.map(([value, label]) => <option key={value} value={value}>{label}</option>)}
              </select>
            </label>
            <label className="workflow-inspector-text">
              <span>Target number</span>
              <input
                className="ui-input"
                type="number"
                step="any"
                value={item.expected}
                onChange={event => updateAt(index, { ...item, expected: event.target.value })}
              />
            </label>
          </div>
        </> : null}
        {item.kind === "field_equals_run_value" ? <>
          <SelectorFields
            title="File field"
            selector={item.selector}
            onChange={selector => updateAt(index, { ...item, selector })}
          />
          <label className="workflow-inspector-text">
            <span>Compare against this run&apos;s</span>
            <select
              className="ui-select"
              value={item.run_value.kind}
              onChange={event => {
                const kind = event.target.value as WorkflowProofRunValue["kind"]
                const run_value: WorkflowProofRunValue = kind === "input_field"
                  ? { kind: "input_field", selector: { kind: "key", key: "commit" } }
                  : { kind }
                updateAt(index, { ...item, run_value })
              }}
            >
              <option value="input_field">Run input field (for example commit)</option>
              <option value="run_id">Run ID</option>
              <option value="workflow_id">Workflow ID</option>
            </select>
          </label>
          {item.run_value.kind === "input_field" ? <SelectorFields
            title="Run input"
            selector={item.run_value.selector}
            onChange={selector => updateAt(index, { ...item, run_value: { kind: "input_field", selector } })}
          /> : null}
        </> : null}
        {item.kind === "fields_differ" ? <>
          <SelectorFields
            title="First field"
            selector={item.first}
            onChange={first => updateAt(index, { ...item, first })}
          />
          <label className="workflow-inspector-text">
            <span>Second file (optional, defaults to same file)</span>
            <input
              className="ui-input"
              value={item.second_path ?? ""}
              placeholder="Leave empty to use the same file"
              onChange={event => updateAt(index, { ...item, second_path: event.target.value || null })}
            />
          </label>
          <SelectorFields
            title="Second field"
            selector={item.second}
            onChange={second => updateAt(index, { ...item, second })}
          />
        </> : null}
        <label className="workflow-inspector-check">
          <input
            type="checkbox"
            checked={item.require_fresh !== false}
            disabled={busy}
            onChange={event => updateAt(index, { ...item, require_fresh: event.target.checked })}
          />
          <span>Must be created or updated during this run</span>
        </label>
      </article>
      })}
    </div>}
    {validationError ? <p className="workflow-proof-error" role="alert">{validationError}</p> : null}
    <div className="workflow-node-field-actions">
      <ActionControl action="workflow.node">
        <button type="button" className="button-inverted" disabled={busy} onClick={save}>
          Save proof checks
        </button>
      </ActionControl>
    </div>
  </section>
})

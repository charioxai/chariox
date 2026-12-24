// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { TextField } from "../../design-system/TextField.js"
import { SelectField } from "../../design-system/SelectField.js"
import { memo } from "react"
import type { VaultUseError, VaultUseFields } from "@chariox/terminal-domain"

export const vaultKinds = ["Password", "API key", "2FA code", "Command secret", "File secret", "Payment card"] as const
/** The Kinds that keep one stored value, so an entry can move between them in place. */
export const editableVaultKinds = ["Password", "API key", "Command secret", "File secret"] as const

/** Kind and Use of one entry: each Use field has its own label and its own error beside it. */
export const VaultKindUseFields = memo(function VaultKindUseFields({ kinds, kind, onKind, use, onUse, errors, disabled, autoFocus }: {
  readonly kinds: readonly string[]; readonly kind: string; readonly onKind: (kind: string) => void
  readonly use: VaultUseFields; readonly onUse: (use: VaultUseFields) => void
  readonly errors: readonly VaultUseError[]; readonly disabled: boolean; readonly autoFocus?: boolean
}) {
  const refusal = (field: VaultUseError["field"]) => { const error = errors.find(candidate => candidate.field === field); return error ? <span className="vault-field-error" role="alert" data-vault-field-error={field}>{error.message}</span> : null }
  return <>
    <label>Kind<SelectField aria-label="Kind" value={kind} disabled={disabled} autoFocus={autoFocus} onChange={event => onKind(event.currentTarget.value)}>{kinds.map(name => <option key={name}>{name}</option>)}</SelectField></label>
    {kind === "Payment card" ? null : <>
      {kind === "Command secret" ? <label>Variable name<TextField aria-label="Variable name" placeholder="CLOUDFLARE_API_TOKEN, empty for stdin" maxLength={128} aria-invalid={errors.some(error => error.field === "variable")} value={use.variable} disabled={disabled} onChange={event => onUse({ ...use, variable: event.currentTarget.value })} />{refusal("variable")}</label> : null}
      <label>{kind === "Command secret" ? "Service site" : kind === "File secret" ? "File path" : "Site"}<TextField aria-label={kind === "Command secret" ? "Service site" : "Use"} required maxLength={2048} aria-invalid={errors.some(error => error.field === "usage")} value={use.usage} disabled={disabled} onChange={event => onUse({ ...use, usage: event.currentTarget.value })} />{refusal("usage")}</label>
    </>}
  </>
})

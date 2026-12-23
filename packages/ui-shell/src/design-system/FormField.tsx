// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type HTMLAttributes, type ReactElement, type ReactNode, useId, Children, cloneElement, isValidElement } from "react"

export type FormFieldProps = Omit<HTMLAttributes<HTMLDivElement>, "children"> & {
  readonly label: ReactNode
  readonly description?: ReactNode
  readonly error?: ReactNode
  readonly required?: boolean
  readonly children: ReactElement
}

export const FormField = memo(function FormField({
  label,
  description,
  error,
  required,
  children,
  className,
  ...rest
}: FormFieldProps): ReactElement {
  const id = useId()
  const controlId = `${id}-control`
  const descId = description ? `${id}-desc` : undefined
  const errId = error ? `${id}-err` : undefined
  const describedBy = [descId, errId].filter(Boolean).join(" ") || undefined

  const control = isValidElement(children)
    ? cloneElement(children as ReactElement<Record<string, unknown>>, {
        id: (children.props as Record<string, unknown>).id ?? controlId,
        "aria-invalid": error ? "true" : undefined,
        "aria-describedby": describedBy,
        "aria-required": required ? "true" : undefined,
      })
    : children

  return (
    <div
      className={className ? `ds-form-field ${className}` : "ds-form-field"}
      data-invalid={error ? "true" : undefined}
      {...rest}
    >
      <label className="ds-form-label" htmlFor={controlId}>
        {label}
        {required && <span className="ds-form-required" aria-hidden="true">*</span>}
      </label>
      {control}
      {description && !error && (
        <span id={descId} className="ds-form-description">{description}</span>
      )}
      {error && (
        <span id={errId} className="ds-form-error" role="alert">{error}</span>
      )}
    </div>
  )
})

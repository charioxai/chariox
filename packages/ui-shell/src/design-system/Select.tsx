// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type ReactElement, type SelectHTMLAttributes } from "react"

export type SelectProps = SelectHTMLAttributes<HTMLSelectElement> & {
  readonly wrapperClassName?: string
}

export const Select = memo(function Select({ className, wrapperClassName, children, ...rest }: SelectProps): ReactElement {
  return (
    <div className={wrapperClassName ? `ds-select ${wrapperClassName}` : "ds-select"}>
      <select
        className={className ? `ds-select-native ${className}` : "ds-select-native"}
        {...rest}
      >
        {children}
      </select>
      <span className="ds-select-caret" aria-hidden="true" />
    </div>
  )
})

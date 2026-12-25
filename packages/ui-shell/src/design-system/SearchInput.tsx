// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type InputHTMLAttributes } from "react"

/** A field that narrows a list while the person types. */
export const SearchInput = forwardRef<HTMLInputElement, Omit<InputHTMLAttributes<HTMLInputElement>, "type">>(function SearchInput(props, ref) {
  return <input ref={ref} type="search" {...props} />
})

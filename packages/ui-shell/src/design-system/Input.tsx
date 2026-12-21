// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type InputHTMLAttributes } from "react"

export type InputVariant = "default" | "inline"

export type InputProps = InputHTMLAttributes<HTMLInputElement> & {
  readonly variant?: InputVariant
}

export const Input = forwardRef<HTMLInputElement, InputProps>(function Input({ variant = "default", className, ...rest }, ref) {
  return (
    <input
      ref={ref}
      className={className ? `ds-input ${className}` : "ds-input"}
      data-variant={variant !== "default" ? variant : undefined}
      {...rest}
    />
  )
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type ButtonHTMLAttributes, type ReactElement, type ReactNode } from "react"

export type ButtonVariant = "primary" | "secondary" | "ghost" | "minimal"
export type ButtonSize = "sm" | "md" | "lg"

export type ButtonProps = ButtonHTMLAttributes<HTMLButtonElement> & {
  readonly variant?: ButtonVariant
  readonly size?: ButtonSize
  readonly icon?: ReactNode
}

export const Button = memo(function Button({
  variant = "ghost",
  size = "md",
  icon,
  children,
  className,
  ...rest
}: ButtonProps): ReactElement {
  return (
    <button
      className={className ? `ds-button ${className}` : "ds-button"}
      data-variant={variant}
      data-size={size !== "md" ? size : undefined}
      {...rest}
    >
      {icon != null && <span className="ds-button-icon" aria-hidden="true">{icon}</span>}
      {children}
    </button>
  )
})

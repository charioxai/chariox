// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, type ButtonHTMLAttributes } from "react"

export type ActionButtonKind = "secondary" | "inverted" | "danger" | "ghost" | "success"

export type ActionButtonProps = ButtonHTMLAttributes<HTMLButtonElement> & {
  /** Inverted is the one thing to do here; secondary is everything beside it; danger cannot be undone; ghost has no surface of its own; success starts or takes a call. */
  readonly kind: ActionButtonKind
  /** The lower button of rows and toolbars. */
  readonly compact?: boolean
}

/** The shell's button with a word on it (its look: terminal-os/button-styles.ts). `className` only places it. */
export const ActionButton = forwardRef<HTMLButtonElement, ActionButtonProps>(function ActionButton({ kind, compact, className, ...rest }, ref) {
  return <button ref={ref} type="button" className={`button-${kind}${compact ? " button-compact" : ""}${className ? ` ${className}` : ""}`} {...rest} />
})

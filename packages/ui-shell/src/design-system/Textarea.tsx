// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { forwardRef, useCallback, useLayoutEffect, useRef, type TextareaHTMLAttributes } from "react"

export type TextareaVariant = "default" | "inline"

export type TextareaProps = TextareaHTMLAttributes<HTMLTextAreaElement> & {
  readonly variant?: TextareaVariant
}

export const Textarea = forwardRef<HTMLTextAreaElement, TextareaProps>(function Textarea({ variant = "default", className, value, defaultValue, ...rest }, ref) {
  const localRef = useRef<HTMLTextAreaElement | null>(null)
  useLayoutEffect(() => {
    const element = localRef.current
    if (element && value !== undefined) {
      const next = String(value)
      if (element.value !== next) element.value = next
    }
  })
  const setRef = useCallback((node: HTMLTextAreaElement | null) => {
    localRef.current = node
    if (typeof ref === "function") ref(node)
    else if (ref) ref.current = node
  }, [ref])
  return (
    <textarea
      ref={setRef}
      defaultValue={value !== undefined ? undefined : defaultValue}
      className={className ? `ds-input ds-textarea ${className}` : "ds-input ds-textarea"}
      data-variant={variant !== "default" ? variant : undefined}
      {...rest}
    />
  )
})

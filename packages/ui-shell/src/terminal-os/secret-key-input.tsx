// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared ergonomic entry row for long API keys and secrets on phone and desktop:
// one-tap Paste from clipboard, Show/Hide toggle (masked by default), and one-tap Clear
// without resizing its container.
import { memo, useCallback, useEffect, useId, useRef, useState, type ChangeEvent, type KeyboardEvent, type Ref, type RefObject } from "react"
import { Icon } from "./icon.js"
import { setFieldValueSync } from "./phone-keyboard/field-bridge.js"
import { useCompact } from "./use-compact.js"

const MAX_REMOTE_API_KEY_HINT_CHARS = 60

/** Plain-word one-line hint (at most 60 chars) shown beside long API key fields on the phone. */
export function remoteApiKeyHint(
  machineName: string | null | undefined,
  section: "Voice" | "Vault" | "Accounts",
): string {
  const cleaned = machineName?.trim()
  if (cleaned) {
    const named = `Or paste on your computer: pick ${cleaned}, then ${section}.`
    if (named.length <= MAX_REMOTE_API_KEY_HINT_CHARS) return named
  }
  return `Or paste on your computer: pick this phone, then ${section}.`
}

export interface SecretKeyInputProps {
  readonly inputRef?: RefObject<HTMLInputElement | null>
  readonly id?: string
  readonly name?: string
  readonly ariaLabel?: string
  readonly autoComplete?: string
  readonly maxLength?: number
  readonly required?: boolean
  readonly autoFocus?: boolean
  readonly disabled?: boolean
  readonly placeholder?: string
  /** Trim surrounding whitespace and accidental line breaks when pasting API keys copied from chats/mail. */
  readonly stripLineBreaks?: boolean
  /** Optional one-line hint shown only on compact (phone) screens beside long API key fields. */
  readonly remoteHint?: string
  readonly dataAttributes?: Readonly<Record<string, string | boolean | undefined>>
  readonly onChange?: (event: ChangeEvent<HTMLInputElement>) => void
  readonly onKeyDown?: (event: KeyboardEvent<HTMLInputElement>) => void
}

function assignRef<T>(ref: Ref<T> | undefined, value: T | null): void {
  if (!ref) return
  if (typeof ref === "function") ref(value)
  else (ref as { current: T | null }).current = value
}

export const SecretKeyInput = memo(function SecretKeyInput({
  inputRef,
  id,
  name,
  ariaLabel,
  autoComplete = "off",
  maxLength,
  required,
  autoFocus,
  disabled = false,
  placeholder,
  stripLineBreaks = false,
  remoteHint,
  dataAttributes,
  onChange,
  onKeyDown,
}: SecretKeyInputProps) {
  const compact = useCompact()
  const hintId = useId()
  const showRemoteHint = Boolean(compact && remoteHint)
  const localRef = useRef<HTMLInputElement | null>(null)
  const [visible, setVisible] = useState(false)
  const [hasValue, setHasValue] = useState(false)
  const [pasteState, setPasteState] = useState<"idle" | "pasted" | "empty" | "unavailable">("idle")
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const aliveRef = useRef(true)

  useEffect(() => {
    aliveRef.current = true
    return () => {
      aliveRef.current = false
      if (timerRef.current !== null) clearTimeout(timerRef.current)
    }
  }, [])

  const setRef = useCallback((node: HTMLInputElement | null) => {
    localRef.current = node
    assignRef(inputRef, node)
    setHasValue(Boolean(node?.value))
  }, [inputRef])

  const flashState = useCallback((next: "pasted" | "empty" | "unavailable") => {
    if (!aliveRef.current) return
    setPasteState(next)
    if (timerRef.current !== null) clearTimeout(timerRef.current)
    timerRef.current = setTimeout(() => {
      timerRef.current = null
      if (aliveRef.current) setPasteState("idle")
    }, 1600)
  }, [])

  const applyValue = useCallback((nextValue: string, inputType: string) => {
    const field = localRef.current
    if (!field) return
    const bounded = typeof maxLength === "number" && maxLength > 0 ? nextValue.slice(0, maxLength) : nextValue
    setFieldValueSync(field, bounded, bounded.length, inputType, bounded || null)
    setHasValue(bounded.length > 0)
    field.focus()
  }, [maxLength])

  const handlePaste = useCallback(async () => {
    if (disabled) return
    const clipboard = localRef.current?.ownerDocument?.defaultView?.navigator?.clipboard ?? globalThis.navigator?.clipboard
    if (!clipboard?.readText) {
      flashState("unavailable")
      return
    }
    try {
      const raw = await clipboard.readText()
      if (!aliveRef.current) return
      const cleaned = stripLineBreaks ? raw.replace(/[\r\n]+/g, "").trim() : raw
      if (!cleaned) {
        flashState("empty")
        return
      }
      applyValue(cleaned, "insertFromPaste")
      flashState("pasted")
    } catch {
      if (aliveRef.current) flashState("unavailable")
    }
  }, [disabled, stripLineBreaks, applyValue, flashState])

  const handleClear = useCallback(() => {
    if (disabled) return
    applyValue("", "deleteContentBackward")
    setPasteState("idle")
  }, [disabled, applyValue])

  const handleChange = useCallback((event: ChangeEvent<HTMLInputElement>) => {
    setHasValue(event.currentTarget.value.length > 0)
    onChange?.(event)
  }, [onChange])

  const pasteLabel = pasteState === "pasted" ? "Pasted" : pasteState === "empty" ? "Empty" : pasteState === "unavailable" ? "Blocked" : "Paste"

  return (
    <span className="secret-key-field" data-secret-key-field>
      <input
        ref={setRef}
        id={id}
        name={name}
        className="ui-input secret-key-input"
        type={visible ? "text" : "password"}
        aria-label={ariaLabel}
        aria-describedby={showRemoteHint ? hintId : undefined}
        autoComplete={autoComplete}
        autoCapitalize="none"
        autoCorrect="off"
        spellCheck={false}
        data-secret-key-input=""
        maxLength={maxLength}
        required={required}
        autoFocus={autoFocus}
        disabled={disabled}
        placeholder={placeholder}
        onChange={handleChange}
        onKeyDown={onKeyDown}
        {...dataAttributes}
      />
      <button
        type="button"
        className="window-action secret-key-icon-btn"
        data-action="toggle-secret-visibility"
        aria-label={visible ? "Hide value" : "Show value"}
        aria-pressed={visible}
        data-tooltip={visible ? "Hide" : "Show"}
        disabled={disabled}
        onPointerDown={event => event.preventDefault()}
        onClick={() => setVisible(current => !current)}
      >
        <Icon name={visible ? "eye-closed" : "eye"} />
      </button>
      <button
        type="button"
        className="window-action secret-key-icon-btn"
        data-action="clear-secret"
        aria-label="Clear value"
        data-tooltip="Clear"
        disabled={disabled || !hasValue}
        onPointerDown={event => event.preventDefault()}
        onClick={handleClear}
      >
        <Icon name="close" />
      </button>
      <button
        type="button"
        className="button-secondary secret-key-paste"
        data-action="paste-secret"
        data-paste-state={pasteState !== "idle" ? pasteState : undefined}
        aria-label="Paste from clipboard"
        disabled={disabled}
        onPointerDown={event => event.preventDefault()}
        onClick={() => { void handlePaste() }}
      >
        <Icon name={pasteState === "pasted" ? "check" : "paste"} />
        <span>{pasteLabel}</span>
      </button>
      {showRemoteHint ? <span id={hintId} className="secret-key-remote-hint" data-secret-key-remote-hint>{remoteHint}</span> : null}
    </span>
  )
})

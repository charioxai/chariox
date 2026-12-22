export function renderInteractionCustomChoiceValue(
  value: string,
  placeholder: string,
  inputKind?: "text" | "secret" | null,
): string {
  const safeValue = typeof value === "string" ? value : ""
  const safePlaceholder = typeof placeholder === "string" ? placeholder : ""
  if (!safeValue) {
    return safePlaceholder ? `<${safePlaceholder}>` : ""
  }
  if (inputKind !== "secret") {
    return safeValue
  }
  return "*".repeat(Math.max(1, Math.min(safeValue.length, 24)))
}

/** The free-text option's line: the agent's own label (none, none shown), then the value or the agent's hint, with no text of ours. */
export function customChoiceLine(
  index: number,
  custom: { label: string; placeholder?: string | null; input_kind?: "text" | "secret" | null },
  value: string,
  selected: boolean,
  editing: boolean,
): string {
  const safeIndex = Number.isFinite(index) && index >= 0 ? Math.floor(index) : 0
  const rendered = renderInteractionCustomChoiceValue(value, custom.placeholder ?? "", custom.input_kind)
  return `${selected ? ">" : " "} ${safeIndex + 1}.${custom.label ? `${custom.label}: ` : " "}${rendered}${editing ? "_" : ""}`
}

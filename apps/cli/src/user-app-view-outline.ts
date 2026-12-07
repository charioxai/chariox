/** App text is data, including descriptions/roles; never terminal control bytes. */
export function appViewText(value: unknown, limit = 1024): string {
  return typeof value === "string" ? value.slice(0, limit).replace(/[\u0000-\u001f\u007f-\u009f]/g,
    char => "\\u" + char.charCodeAt(0).toString(16).padStart(4, "0")) : ""
}

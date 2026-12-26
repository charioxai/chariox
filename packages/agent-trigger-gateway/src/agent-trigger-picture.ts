/** What the kernel answers with a picture an answer names. */
export type PictureContent = { content_base64?: string | null; truncated?: boolean; size_bytes?: number }

const maxPictureBytes = 8 * 1024 * 1024

// By its first bytes, not by its name: anything else is never shown as a picture. "RIFF", four bytes of length, "WEBP".
function pictureMime(head: string): string | null {
  if (head.startsWith("\x89PNG\r\n\x1a\n")) return "image/png"
  if (head.startsWith("\xff\xd8\xff")) return "image/jpeg"
  if (/^GIF8[79]a/.test(head)) return "image/gif"
  return head.startsWith("RIFF") && head.slice(8, 12) === "WEBP" ? "image/webp" : null
}

/** A picture to show. Null when it is missing, too large or not a PNG, JPEG, GIF or WebP image. */
export function pictureOf(content: PictureContent | undefined): { mime: string; base64: string } | null {
  if (!content?.content_base64 || content.truncated || (content.size_bytes ?? 0) > maxPictureBytes) return null
  let head: string
  try { head = atob(content.content_base64.slice(0, 16)) } catch { return null }
  const mime = pictureMime(head)
  return mime ? { mime, base64: content.content_base64 } : null
}

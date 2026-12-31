// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { sanitizeExternalFileName, type PromptAttachment } from "@chariox/terminal-domain"

export async function readPromptFiles(files: readonly File[]): Promise<readonly PromptAttachment[]> {
  return Promise.all(files.map(async file => {
    const name = sanitizeExternalFileName(file.name) ?? "attachment"
    const data = await new Promise<string>((resolve, reject) => {
      const reader = new FileReader()
      reader.onload = () => typeof reader.result === "string" ? resolve(reader.result) : reject(new Error(`Could not read ${name}. Select it again.`))
      reader.onerror = () => reject(new Error(`Could not read ${name}. Select it again.`))
      reader.readAsDataURL(file)
    })
    return { url: `chariox-terminal://prompt-attachment/${crypto.randomUUID()}/${encodeURIComponent(name)}`, filename: name, mime: file.type || "application/octet-stream", contents_base64: data.slice(data.indexOf(",") + 1) }
  }))
}

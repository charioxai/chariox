// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { randomUUID } from "node:crypto";

// Prompt defaults live only with the open dialog. The shared prompt shows its
// bounded initial reply; answer results and the event journal never echo it.
const BEFOREUNLOAD_DEFAULT_MESSAGE = "Leave site? Changes you made may not be saved.";

export class BrowserDialogDefaults {
  constructor() {
    this.byTarget = new Map();
    this.dialogs = new Map();
    this.permissions = new Map();
    this.passwordSaves = new Map();
    this.answering = new Set();
  }

  observe(message, targetId, documentId) {
    if (message?.method === "Chariox.browserDisconnected") {
      this.clear();
      return;
    }
    if (!targetId) return;
    if (message.method === "Page.javascriptDialogOpening") {
      this.delete(targetId);
      const { type, message: text, url } = message.params ?? {};
      if (!["alert", "confirm", "prompt", "beforeunload"].includes(type)) return;
      let origin = "null";
      try { origin = new URL(url).origin; } catch { /* CDP may omit the initiating URL. */ }
      const rawMessage = typeof text === "string" ? text.slice(0, 8192) : "";
      const dialogMessage = type === "beforeunload" && !rawMessage.trim() ? BEFOREUNLOAD_DEFAULT_MESSAGE : rawMessage;
      this.dialogs.set(targetId, { dialog_id: randomUUID(), target_id: targetId,
        document_id: documentId, kind: type, message: dialogMessage, origin });
      if (message.params?.type === "prompt") {
        const text = message.params.defaultPrompt ?? "";
        const bounded = typeof text === "string" && text.length <= 2048 && Buffer.byteLength(text, "utf8") <= 2048;
        this.byTarget.set(targetId, { documentId, text: bounded ? text : null });
        if (bounded) this.dialogs.get(targetId).default_prompt = text;
      }
    } else if (
      message.method === "Page.javascriptDialogClosed" ||
      message.method === "Target.targetDestroyed" ||
      message.method === "Target.targetCrashed" ||
      message.method === "Inspector.targetCrashed" ||
      (message.method === "Page.frameNavigated" && !message.params?.frame?.parentId)
    ) {
      this.delete(targetId);
    }
  }

  get(targetId, documentId) {
    const entry = this.byTarget.get(targetId);
    return entry?.documentId === documentId ? entry.text : undefined;
  }

  pending(currentDocumentForTarget) {
    const saves = [...this.passwordSaves.values()].map(dialog => {
      const currentDoc = typeof currentDocumentForTarget === "function"
        ? currentDocumentForTarget(dialog.target_id)
        : null;
      return { ...dialog, ...(typeof currentDoc === "string" && currentDoc ? { document_id: currentDoc } : {}) };
    });
    return [...this.dialogs.values(), ...this.permissions.values(), ...saves].map(dialog => ({ ...dialog }));
  }
  current(targetId, dialogId, documentId, currentDocumentForTarget) {
    const save = this.passwordSaves.get(dialogId);
    if (save) {
      if (save.target_id !== targetId) return false;
      const currentDoc = typeof currentDocumentForTarget === "function"
        ? currentDocumentForTarget(targetId)
        : null;
      return save.document_id === documentId || (typeof currentDoc === "string" && currentDoc === documentId);
    }
    const dialog = this.permissions.get(dialogId) ?? this.dialogs.get(targetId);
    return dialog?.dialog_id === dialogId && dialog.target_id === targetId && dialog.document_id === documentId;
  }
  claim(targetId, dialogId, documentId) {
    if (!this.current(targetId, dialogId, documentId) || this.answering.has(dialogId)) return false;
    this.answering.add(dialogId);
    return true;
  }
  release(dialogId) { this.answering.delete(dialogId); }
  delete(targetId) {
    const prev = this.dialogs.get(targetId);
    if (prev) this.answering.delete(prev.dialog_id);
    this.byTarget.delete(targetId);
    this.dialogs.delete(targetId);
  }
  clear() { this.byTarget.clear(); this.dialogs.clear(); this.permissions.clear(); this.passwordSaves.clear(); this.answering.clear(); }
}

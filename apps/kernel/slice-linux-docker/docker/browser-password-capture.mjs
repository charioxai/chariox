// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { randomUUID } from 'node:crypto';
import { installPasswordCaptureShim } from './browser-password-capture-shim.mjs';

// Row 1414: CDP-side coordinator for Browser "Save to Vault" prompts.
// Passwords live only in this host-memory map until the owner saves or dismisses them;
// public browser state and dialog lists receive only origin/username metadata.
export const passwordCaptureBinding = '__charioxPasswordCapture';
export const PASSWORD_CAPTURE_WORLD = '__chariox_password_capture';

const DEFAULT_TTL_MS = 120_000;
const MAX_PAYLOAD_BYTES = 32_768;
const MAX_PASSWORD_BYTES = 16_384;
const MAX_STORED_USERNAME_CHARS = 512;
const MAX_DISPLAY_USERNAME_CHARS = 200;
const MAX_LABEL_CHARS = 160;
const MAX_PENDING_GLOBAL = 16;
const MASKED_PLACEHOLDER = /^[\u2022\u25CF\u2219\u00B7*]{4,}$/;

function siteDisplay(origin) {
  try {
    const url = new URL(origin);
    return url.host || origin;
  } catch {
    return origin;
  }
}

// Private username stored encrypted inside the Vault SiteLogin pair.
// Kept full up to 512 chars (matching Rust MAX_SITE_LOGIN_USERNAME_CHARS) and never dropped
// because a short password happens to appear as a substring inside the username.
function cleanStoredUsername(raw) {
  if (typeof raw !== 'string') return '';
  const cleaned = raw.replace(/[\x00-\x1f\x7f]/g, '').trim();
  if (!cleaned || [...cleaned].length > MAX_STORED_USERNAME_CHARS) return '';
  return cleaned;
}

// Display-only username for the owner's in-browser confirmation sentence; never used for storage
// and never used for `default_prompt` (which stays site-only so plaintext metadata never carries
// a username or truncated username prefix).
function cleanDisplayUsername(raw, password) {
  if (typeof raw !== 'string') return '';
  const cleaned = raw.replace(/[\x00-\x1f\x7f]/g, '').trim().slice(0, MAX_DISPLAY_USERNAME_CHARS);
  if (!cleaned || cleaned === password || cleaned.includes(password)) return '';
  return cleaned;
}

function formatSavePrompt(origin, displayUsername) {
  const site = siteDisplay(origin);
  if (displayUsername) {
    return {
      message: `Save password for ${displayUsername} on ${site} to Vault?`,
      default_prompt: site.slice(0, MAX_LABEL_CHARS),
    };
  }
  return {
    message: `Save password for ${site} to Vault?`,
    default_prompt: site.slice(0, MAX_LABEL_CHARS),
  };
}

function validPassword(password) {
  if (typeof password !== 'string' || password.length === 0) return false;
  if (Buffer.byteLength(password, 'utf8') > MAX_PASSWORD_BYTES) return false;
  if (MASKED_PLACEHOLDER.test(password)) return false;
  return true;
}

export class BrowserPasswordCapture {
  constructor(owner, { ttlMs = DEFAULT_TTL_MS } = {}) {
    this.owner = owner;
    this.ttlMs = ttlMs;
    this.contexts = new Map();
    this.pendingByDialog = new Map();
    this.dialogByTarget = new Map();
  }

  async install(connection, sessionId) {
    await Promise.all([
      connection.send(
        'Runtime.addBinding',
        { name: passwordCaptureBinding, executionContextName: PASSWORD_CAPTURE_WORLD },
        sessionId,
      ),
      connection.send(
        'Page.addScriptToEvaluateOnNewDocument',
        {
          source: `(${installPasswordCaptureShim})(${JSON.stringify(passwordCaptureBinding)})`,
          worldName: PASSWORD_CAPTURE_WORLD,
          runImmediately: true,
        },
        sessionId,
      ),
    ]);
  }

  /**
   * Observe a CDP event. Returns `true` when the message is a password-capture binding
   * payload so the caller short-circuits before passive capture or event journaling.
   */
  observe(message) {
    const { method, params = {}, sessionId } = message ?? {};
    const target = this.owner.targetsBySession.get(sessionId);
    if (method === 'Runtime.executionContextCreated' && target) {
      const context = params.context;
      if (
        context?.name === PASSWORD_CAPTURE_WORLD &&
        typeof context.origin === 'string' &&
        /^https?:\/\//.test(context.origin)
      ) {
        let origin;
        try {
          origin = new URL(context.origin).origin;
        } catch {
          return false;
        }
        this.contexts.set(`${sessionId}:${context.id}`, {
          target,
          sessionId,
          contextId: context.id,
          origin,
          frameId: context.auxData?.frameId ?? null,
        });
      }
      return false;
    }
    if (method === 'Runtime.executionContextDestroyed') {
      this.contexts.delete(`${sessionId}:${params.executionContextId}`);
      return false;
    }
    if (method === 'Runtime.executionContextsCleared') {
      for (const [key, context] of this.contexts) {
        if (context.sessionId === sessionId) this.contexts.delete(key);
      }
      return false;
    }
    if (['Target.targetDestroyed', 'Target.targetCrashed', 'Inspector.targetCrashed'].includes(method)) {
      this.dropTarget(target ?? params.targetId);
      return false;
    }
    if (method === 'Runtime.bindingCalled' && params.name === passwordCaptureBinding) {
      this.#handleBinding(sessionId, params);
      // Always consume this event so secret bytes never reach passiveCapture or eventJournal.
      return true;
    }
    return false;
  }

  #handleBinding(sessionId, params) {
    const context = this.contexts.get(`${sessionId}:${params.executionContextId}`);
    if (!context || typeof params.payload !== 'string') return;
    if (Buffer.byteLength(params.payload, 'utf8') > MAX_PAYLOAD_BYTES) return;
    let parsed;
    try {
      parsed = JSON.parse(params.payload);
    } catch {
      return;
    }
    const password = parsed?.password;
    if (!validPassword(password)) return;
    // Skip prompting when the submitted password was already filled from Vault in this session.
    if (this.owner.protectedValues?.has(password)) return;
    const storedUsername = cleanStoredUsername(parsed?.username);
    const displayUsername = cleanDisplayUsername(parsed?.username, password);
    const documentId = this.owner.documentIdsByTarget.get(context.target);
    if (typeof documentId !== 'string' || !documentId) return;

    const existingDialogId = this.dialogByTarget.get(context.target);
    if (existingDialogId) this.discard(existingDialogId, { notify: false });
    if (this.pendingByDialog.size >= MAX_PENDING_GLOBAL) {
      const oldest = this.pendingByDialog.keys().next().value;
      if (oldest) this.discard(oldest, { notify: false });
    }

    const dialogId = randomUUID();
    const { message, default_prompt } = formatSavePrompt(context.origin, displayUsername);
    const timer = setTimeout(() => {
      this.discard(dialogId);
    }, this.ttlMs);
    timer?.unref?.();

    this.pendingByDialog.set(dialogId, {
      dialog_id: dialogId,
      target_id: context.target,
      document_id: documentId,
      origin: context.origin,
      username: storedUsername,
      password,
      default_prompt,
      timer,
    });
    this.dialogByTarget.set(context.target, dialogId);
    this.owner.dialogDefaults.passwordSaves.set(dialogId, {
      dialog_id: dialogId,
      target_id: context.target,
      document_id: documentId,
      kind: 'save_password',
      origin: context.origin,
      message,
      default_prompt,
    });
    this.changed();
  }

  peek(dialogId, targetId) {
    if (typeof dialogId !== 'string' || !dialogId) return null;
    const entry = this.pendingByDialog.get(dialogId);
    if (!entry) return null;
    if (typeof targetId === 'string' && entry.target_id !== targetId) return null;
    return {
      dialog_id: entry.dialog_id,
      target_id: entry.target_id,
      origin: entry.origin,
      username: entry.username,
      password: entry.password,
      default_prompt: entry.default_prompt,
    };
  }

  discard(dialogId, { notify = true } = {}) {
    const entry = this.pendingByDialog.get(dialogId);
    if (!entry) return false;
    clearTimeout(entry.timer);
    entry.password = '';
    this.pendingByDialog.delete(dialogId);
    if (this.dialogByTarget.get(entry.target_id) === dialogId) {
      this.dialogByTarget.delete(entry.target_id);
    }
    this.owner.dialogDefaults.passwordSaves.delete(dialogId);
    if (notify) this.changed();
    return true;
  }

  dropTarget(targetId) {
    if (!targetId) return;
    for (const [key, context] of this.contexts) {
      if (context.target === targetId) this.contexts.delete(key);
    }
    const dialogId = this.dialogByTarget.get(targetId);
    if (dialogId) this.discard(dialogId);
  }

  clear() {
    for (const entry of this.pendingByDialog.values()) {
      clearTimeout(entry.timer);
      entry.password = '';
    }
    this.contexts.clear();
    this.pendingByDialog.clear();
    this.dialogByTarget.clear();
    this.owner.dialogDefaults.passwordSaves.clear();
  }

  changed() {
    this.owner.onPasswordSaveChanged?.();
  }
}

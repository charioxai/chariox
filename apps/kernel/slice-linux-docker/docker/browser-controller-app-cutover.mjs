// Predecessor App Tab cutover barrier (L17 -> L18):
// Prevents unsaved draft loss across legacy App Tab -> Chariox Desktop upgrades
// by fencing new Tab and edit admission, settling in-flight opens before
// inventorying, protecting outgoing documents before Page.navigate/Page.reload,
// pinning foreground and background Tabs against idle retirement, and directly
// inventorying persisted predecessor-profile drafts before any legacy view runs.
import { createHash, randomUUID } from "node:crypto";
import { mkdir, open as openFile, readdir, readFile, rename, rm } from "node:fs/promises";
import { dirname, join } from "node:path";
import { BrowserControllerError } from "./browser-controller-cdp.mjs";

const DEFAULT_CAPTURE_TIMEOUT_MS = 5_000;
const MAX_DRAFT_BYTES = 2 * 1024 * 1024;
const ALLOWED_CUTOVER_AGENT_CALLS = new Set(["state", "registrations", "changes", "clear_confirmation"]);
const ALLOWED_CUTOVER_CALL_METHODS = new Set([
  "view_state", "view_changes", "view_actions", "view_account",
  "save_draft", "export_document", "export_scene", "export_workbook",
  "save", "save_document", "save_scene", "save_workbook",
]);

function sha256Hex(buffer) {
  return createHash("sha256").update(buffer).digest("hex");
}

async function atomicWriteFsync(filePath, content) {
  await mkdir(dirname(filePath), { recursive: true, mode: 0o700 });
  const tempPath = `${filePath}.${process.pid}.${randomUUID()}.tmp`;
  const data = Buffer.isBuffer(content) ? content : Buffer.from(String(content), "utf8");
  const handle = await openFile(tempPath, "wx", 0o600);
  try {
    await handle.writeFile(data);
    await handle.sync();
  } catch (error) {
    await handle.close().catch(() => {});
    await rm(tempPath, { force: true }).catch(() => {});
    throw error;
  }
  await handle.close();
  await rename(tempPath, filePath);
  return { bytes: data.byteLength, sha256: sha256Hex(data) };
}

function normalizeDraftRecord(raw, fallback) {
  if (!raw || typeof raw !== "object") return null;
  const payload = raw.payload ?? raw.data ?? raw.value ?? null;
  const dirty = Boolean(raw.dirty ?? (payload != null && payload !== "" && JSON.stringify(payload) !== "{}"));
  if (!dirty && payload == null) return null;
  const encoded = typeof payload === "string"
    ? Buffer.from(payload, "utf8")
    : Buffer.from(JSON.stringify(payload ?? {}), "utf8");
  if (encoded.byteLength > MAX_DRAFT_BYTES) {
    throw new BrowserControllerError("app_cutover_draft_too_large", "App draft exceeds the 2 MiB cutover recovery limit");
  }
  const revision = raw.baseRevision ?? raw.base_revision ?? raw.revision ?? null;
  return {
    dirty,
    entityId: String(raw.entityId ?? raw.entity_id ?? fallback.entityId ?? "default"),
    origin: String(raw.origin ?? fallback.origin ?? ""),
    installation: String(raw.installation ?? fallback.installation ?? ""),
    baseRevision: revision === null || revision === undefined ? null : String(revision),
    payloadBytes: encoded,
    sha256: sha256Hex(encoded),
    storageKey: raw.storageKey ?? raw.key ?? null,
  };
}

/**
 * Direct predecessor-profile web-storage draft reader.
 * Reads persisted App draft snapshots from a profile directory on disk without
 * initializing any legacy App view (preventing legacy startup routines such as
 * Univer's initial open from deleting `chariox.univer.draft` before copy).
 * Throws on unreadable profile directories or corrupt draft files so cutover holds.
 */
export async function readProfileDraftsFromDisk(profileDir) {
  if (!profileDir) return [];
  const draftsRoot = join(profileDir, "app-web-storage-drafts");
  let entries;
  try {
    entries = await readdir(draftsRoot, { withFileTypes: true });
  } catch (error) {
    if (error?.code === "ENOENT") return [];
    throw new Error(`predecessor profile draft store unreadable: ${error?.message ?? error}`);
  }
  const drafts = [];
  for (const entry of entries.sort((a, b) => a.name.localeCompare(b.name))) {
    if (!entry.isFile() || !entry.name.endsWith(".json")) continue;
    const raw = await readFile(join(draftsRoot, entry.name), "utf8");
    const parsed = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object") {
      throw new Error(`corrupt predecessor profile draft record: ${entry.name}`);
    }
    const items = Array.isArray(parsed.drafts) ? parsed.drafts : [parsed];
    for (const item of items) {
      const normalized = normalizeDraftRecord(item, {
        entityId: entry.name.replace(/\.json$/, ""),
        origin: item?.origin ?? "",
        installation: item?.installation ?? "",
      });
      if (normalized?.dirty) drafts.push(normalized);
    }
  }
  return drafts;
}

export class AppCutoverBarrier {
  constructor({ recoveryDir = process.env.CHARIOX_APP_CUTOVER_RECOVERY_DIR ?? null, profileDir = null, profileDraftReader = null, captureTimeoutMs = DEFAULT_CAPTURE_TIMEOUT_MS } = {}) {
    this.recoveryDir = recoveryDir;
    this.profileDir = profileDir;
    this.profileDraftReader = profileDraftReader;
    this.captureTimeoutMs = captureTimeoutMs;
    this.admissionClosed = false;
    this.inflightOpens = new Set();
    this.outgoingFences = new Map(); // targetId -> { documentId, reason }
    this.outgoingCopies = new Map(); // id -> RecoveryItem (persists across navigations until resolved)
    this.active = null;
  }

  /** Tracks every in-flight AppTabs.open() from entry (before target creation/registration). */
  trackOpen(fn) {
    if (this.admissionClosed) {
      return Promise.reject(new BrowserControllerError(
        "app_cutover_active",
        "App Tab admission is closed while cutover is active",
      ));
    }
    let settle;
    const inflight = new Promise((resolve) => { settle = resolve; });
    this.inflightOpens.add(inflight);
    return Promise.resolve()
      .then(fn)
      .finally(() => {
        this.inflightOpens.delete(inflight);
        settle();
      });
  }

  isTargetPinned(targetId) {
    if (!targetId) return false;
    return this.admissionClosed
      || this.outgoingFences.has(targetId)
      || Boolean(this.active?.pinnedTargets.has(targetId));
  }

  isDocumentFenced(targetId) {
    return this.admissionClosed || this.outgoingFences.has(targetId);
  }

  assertMutationAllowed(targetId, { kind = "mutation", method = "" } = {}) {
    if (this.outgoingFences.has(targetId)) {
      throw new BrowserControllerError(
        "app_document_fenced",
        "Outgoing App document is fenced read-only while preserving drafts before navigation/reload",
      );
    }
    if (!this.admissionClosed) return;
    if (kind === "agent" && ALLOWED_CUTOVER_AGENT_CALLS.has(method)) return;
    throw new BrowserControllerError(
      "app_cutover_fenced",
      "App edits and new mutations are fenced read-only while cutover is active",
    );
  }

  isCallBlocked(targetId, method) {
    if (this.outgoingFences.has(targetId)) return true;
    if (!this.admissionClosed) return false;
    return !ALLOWED_CUTOVER_CALL_METHODS.has(method);
  }

  async setPageFence(tabs, sessionId, enabled, reason = "cutover", timeoutMs = this.captureTimeoutMs) {
    if (!tabs.connection) return;
    await tabs.connection.send("Runtime.evaluate", {
      expression: `globalThis.__charioxCutoverFence?.(${JSON.stringify(Boolean(enabled))}, ${JSON.stringify(reason)}) ?? true`,
      awaitPromise: true,
      returnByValue: true,
    }, sessionId, { timeoutMs });
  }

  async settleInflightMutations(app, timeoutMs) {
    if (!app.agentRunning) return;
    let timer;
    const deadline = new Promise((_, reject) => {
      timer = setTimeout(() => reject(new BrowserControllerError(
        "app_cutover_settle_timeout",
        "In-flight App mutation did not settle within the cutover timeout",
      )), timeoutMs);
      timer.unref?.();
    });
    try {
      await Promise.race([app.agentRunning.catch(() => {}), deadline]);
    } finally {
      clearTimeout(timer);
    }
  }

  async captureLiveDraft(tabs, sessionId, app, { reason = "cutover", timeoutMs = this.captureTimeoutMs } = {}) {
    let timer;
    const deadline = new Promise((_, reject) => {
      timer = setTimeout(() => reject(new BrowserControllerError(
        "app_cutover_capture_timeout",
        "Timed out capturing outgoing App draft before navigation/reload",
      )), timeoutMs);
      timer.unref?.();
    });
    let reply;
    try {
      reply = await Promise.race([
        tabs.connection.send("Runtime.evaluate", {
          expression: `globalThis.__charioxCutoverProtectOutgoing?.(${JSON.stringify(reason)}) ?? { dirty: false }`,
          awaitPromise: true,
          returnByValue: true,
        }, sessionId, { timeoutMs }),
        deadline,
      ]);
    } finally {
      clearTimeout(timer);
    }
    if (reply?.exceptionDetails) {
      throw new BrowserControllerError(
        "app_cutover_capture_failed",
        "Failed to capture outgoing App draft before navigation/reload",
      );
    }
    return normalizeDraftRecord(reply?.result?.value, {
      entityId: app.targetId,
      origin: app.origin,
      installation: app.installation,
    });
  }

  async persistRecoveryCopy(kind, draft, { targetId = null, reason = null, recoveryDir = this.recoveryDir } = {}) {
    const id = `${kind}:${draft.installation || "app"}:${draft.entityId}:${draft.sha256.slice(0, 16)}`;
    let copyPath = null;
    if (recoveryDir) {
      const safeName = `${kind}-${draft.sha256.slice(0, 24)}-${randomUUID().slice(0, 8)}.json`;
      copyPath = join(recoveryDir, safeName);
      const envelope = {
        schema: "chariox.app-cutover-recovery.v1",
        id,
        kind,
        reason,
        targetId,
        origin: draft.origin,
        installation: draft.installation,
        entityId: draft.entityId,
        baseRevision: draft.baseRevision,
        storageKey: draft.storageKey,
        sha256: draft.sha256,
        bytes: draft.payloadBytes.byteLength,
        payloadBase64: draft.payloadBytes.toString("base64"),
      };
      await atomicWriteFsync(copyPath, JSON.stringify(envelope, null, 2));
    }
    return {
      id,
      kind,
      reason,
      targetId,
      origin: draft.origin,
      installation: draft.installation,
      entityId: draft.entityId,
      baseRevision: draft.baseRevision,
      storageKey: draft.storageKey,
      sha256: draft.sha256,
      bytes: draft.payloadBytes.byteLength,
      copyPath,
      dirty: true,
    };
  }

  /**
   * Pre-dispatch outgoing document protection for BOTH changed-assets open()
   * (Page.navigate) and reload() (Page.reload):
   * 1. Fence outgoing document read-only.
   * 2. Settle/cancel in-flight mutations on the outgoing document.
   * 3. Durably copy any dirty outgoing draft into the migration-exempt recovery store.
   * 4. On capture failure/timeout, release the fence and throw (aborting navigation/reload).
   * 5. Otherwise hold the fence continuously until Page.frameNavigated replaces the document.
   */
  async protectOutgoingDocument(tabs, sessionId, app, { reason = "navigate", timeoutMs = this.captureTimeoutMs, recoveryDir = this.recoveryDir } = {}) {
    this.outgoingFences.set(app.targetId, { documentId: app.document, reason });
    try {
      await this.settleInflightMutations(app, timeoutMs);
      const draft = await this.captureLiveDraft(tabs, sessionId, app, { reason, timeoutMs });
      if (draft?.dirty) {
        const entry = await this.persistRecoveryCopy(`outgoing-${reason}`, draft, {
          targetId: app.targetId,
          reason,
          recoveryDir,
        });
        this.outgoingCopies.set(entry.id, entry);
        if (this.active) this.active.outgoingCopies.set(entry.id, entry);
        return entry;
      }
      return null;
    } catch (error) {
      await this.releaseOutgoingFence(tabs, sessionId, app);
      throw error;
    }
  }

  async releaseOutgoingFence(tabs, sessionId, app) {
    this.outgoingFences.delete(app.targetId);
    if (!this.admissionClosed) {
      await this.setPageFence(tabs, sessionId, false, "released").catch(() => {});
    }
  }

  onFrameNavigated(targetId) {
    this.outgoingFences.delete(targetId);
  }

  onTargetDetached(app) {
    if (!app) return;
    this.outgoingFences.delete(app.targetId);
    if (this.active && this.active.trackedTabs.has(app.targetId)) {
      const tracked = this.active.trackedTabs.get(app.targetId);
      if (tracked && !this.active.resolutions.has(tracked.id)) {
        this.active.missingTargets.add(app.targetId);
      }
    }
  }

  /**
   * Begins the attested L17 predecessor cutover barrier:
   * 1. Closes host-wide admission for new Tabs and ordinary mutations.
   * 2. Settles all in-flight open() calls before inventorying.
   * 3. Pins every live Tab (foreground AND background), fences it read-only,
   *    and captures/copies dirty drafts.
   * 4. Directly inventories persisted predecessor-profile web-storage drafts
   *    before any legacy view initializes (holding on unreadable profile).
   */
  async begin(tabs, { recoveryDir = this.recoveryDir, profileDir = this.profileDir, profileDraftReader = this.profileDraftReader, timeoutMs = this.captureTimeoutMs } = {}) {
    this.admissionClosed = true;
    await Promise.allSettled([...this.inflightOpens]);

    const cutoverId = `cutover-${randomUUID()}`;
    const state = {
      id: cutoverId,
      recoveryDir,
      pinnedTargets: new Set(),
      trackedTabs: new Map(), // targetId -> TabRecord
      outgoingCopies: new Map(this.outgoingCopies),
      profileDrafts: new Map(), // id -> RecoveryItem
      missingTargets: new Set(),
      unreadableProfileError: null,
      resolutions: new Map(), // itemId -> Resolution
    };
    this.active = state;

    for (const [sessionId, app] of tabs.apps.entries()) {
      state.pinnedTargets.add(app.targetId);
      try {
        await this.settleInflightMutations(app, timeoutMs);
        const draft = await this.captureLiveDraft(tabs, sessionId, app, { reason: "cutover", timeoutMs });
        const itemId = `tab:${app.targetId}`;
        if (draft?.dirty) {
          const copy = await this.persistRecoveryCopy("live-tab", draft, {
            targetId: app.targetId,
            reason: "cutover",
            recoveryDir,
          });
          state.trackedTabs.set(app.targetId, {
            ...copy,
            id: itemId,
            sessionId,
            background: Boolean(app.background),
            captureError: null,
          });
        } else {
          state.trackedTabs.set(app.targetId, {
            id: itemId,
            kind: "live-tab",
            targetId: app.targetId,
            sessionId,
            origin: app.origin,
            installation: app.installation,
            background: Boolean(app.background),
            dirty: false,
            baseRevision: null,
            sha256: null,
            copyPath: null,
            captureError: null,
          });
        }
      } catch (error) {
        state.trackedTabs.set(app.targetId, {
          id: `tab:${app.targetId}`,
          kind: "live-tab",
          targetId: app.targetId,
          sessionId,
          origin: app.origin,
          installation: app.installation,
          background: Boolean(app.background),
          dirty: true,
          baseRevision: null,
          sha256: null,
          copyPath: null,
          captureError: String(error?.message ?? error),
        });
      }
    }

    const reader = profileDraftReader ?? (profileDir ? () => readProfileDraftsFromDisk(profileDir) : null);
    if (reader) {
      try {
        const rawDrafts = await reader();
        for (const item of rawDrafts ?? []) {
          const normalized = item?.payloadBytes
            ? item
            : normalizeDraftRecord(item, { entityId: item?.entityId ?? "profile-draft" });
          if (!normalized?.dirty) continue;
          const copy = await this.persistRecoveryCopy("profile-draft", normalized, {
            reason: "predecessor-profile",
            recoveryDir,
          });
          state.profileDrafts.set(copy.id, copy);
        }
      } catch (error) {
        state.unreadableProfileError = String(error?.message ?? error);
      }
    }

    const verification = this.verify(tabs);
    return {
      cutoverId,
      status: verification.ready ? "ready" : "holding",
      admissionClosed: this.admissionClosed,
      pinnedTargets: [...state.pinnedTargets],
      liveTabs: [...state.trackedTabs.values()],
      outgoingCopies: [...state.outgoingCopies.values()],
      profileDrafts: [...state.profileDrafts.values()],
      unreadableProfileError: state.unreadableProfileError,
      blockers: verification.blockers,
    };
  }

  /**
   * Records a verified resolution for a tracked item (live Tab, outgoing copy,
   * or predecessor-profile draft). Explicit user discard MUST bind to the exact
   * (baseRevision, sha256) of the item.
   */
  resolveItem({ itemId, kind, revision = null, sha256 = null, exportPath = null, confirmedBy = null }) {
    if (!this.active) {
      throw new BrowserControllerError("app_cutover_inactive", "No active cutover barrier");
    }
    const item = this.findTrackedItem(itemId);
    if (!item) {
      throw new BrowserControllerError("app_cutover_unknown_item", `Unknown cutover item: ${itemId}`);
    }
    if (!["saved", "exported", "discarded"].includes(kind)) {
      throw new BrowserControllerError("invalid_request", "Cutover resolution kind must be saved, exported, or discarded");
    }
    if (item.captureError && kind !== "discarded") {
      throw new BrowserControllerError("app_cutover_unverified_item", "An uncaptured Tab cannot be marked saved or exported");
    }
    const expectedRevision = item.baseRevision ?? null;
    const suppliedRevision = revision === null || revision === undefined ? null : String(revision);
    if (kind === "discarded") {
      if (!confirmedBy) {
        throw new BrowserControllerError("app_cutover_discard_unconfirmed", "Explicit user confirmation is required to discard a draft");
      }
      if (!item.captureError && (suppliedRevision !== expectedRevision || sha256 !== item.sha256)) {
        throw new BrowserControllerError(
          "app_cutover_resolution_mismatch",
          "Discard confirmation must match the exact (revision, sha256) of the captured draft",
        );
      }
    } else if (kind === "exported") {
      if (!exportPath || sha256 !== item.sha256) {
        throw new BrowserControllerError(
          "app_cutover_resolution_mismatch",
          "Export resolution must carry an exportPath and match the exact draft sha256",
        );
      }
    } else if (kind === "saved") {
      if (sha256 && item.sha256 && sha256 !== item.sha256) {
        throw new BrowserControllerError(
          "app_cutover_resolution_mismatch",
          "Saved resolution sha256 does not match the captured draft",
        );
      }
    }
    const resolution = { itemId, kind, revision: suppliedRevision, sha256, exportPath, confirmedBy };
    this.active.resolutions.set(itemId, resolution);
    if (item.targetId) this.active.missingTargets.delete(item.targetId);
    if (this.outgoingCopies.has(itemId)) this.outgoingCopies.delete(itemId);
    return resolution;
  }

  findTrackedItem(itemId) {
    if (!this.active) return null;
    for (const tab of this.active.trackedTabs.values()) {
      if (tab.id === itemId) return tab;
    }
    return this.active.outgoingCopies.get(itemId) ?? this.active.profileDrafts.get(itemId) ?? null;
  }

  /**
   * Verifies whether the attested host is clear to stop and activate L18.
   * Keeps the admission and edit fences continuously held.
   */
  verify(tabs) {
    if (!this.active) {
      return {
        ready: false,
        admissionClosed: this.admissionClosed,
        blockers: [{ kind: "cutover_not_started", message: "Cutover barrier has not been started" }],
      };
    }
    const blockers = [];
    if (this.active.unreadableProfileError) {
      blockers.push({
        kind: "unreadable_profile",
        message: this.active.unreadableProfileError,
      });
    }
    const currentTargets = new Set([...tabs.apps.values()].map((app) => app.targetId));
    for (const [targetId, tab] of this.active.trackedTabs.entries()) {
      const resolved = this.active.resolutions.has(tab.id);
      if (this.active.missingTargets.has(targetId) || (!currentTargets.has(targetId) && tab.dirty && !resolved)) {
        blockers.push({
          kind: "missing_tab",
          itemId: tab.id,
          targetId,
          message: `Tracked App Tab ${targetId} disappeared during cutover before verified resolution`,
        });
        continue;
      }
      if (tab.captureError && !resolved) {
        blockers.push({
          kind: "uncaptured_tab",
          itemId: tab.id,
          targetId,
          message: tab.captureError,
        });
      } else if (tab.dirty && !resolved) {
        blockers.push({
          kind: "dirty_tab",
          itemId: tab.id,
          targetId,
          background: tab.background,
          baseRevision: tab.baseRevision,
          sha256: tab.sha256,
          copyPath: tab.copyPath,
          message: `Dirty App Tab ${targetId} requires verified save, export, or exact (revision, sha256) discard`,
        });
      }
    }
    for (const copy of this.active.outgoingCopies.values()) {
      if (!this.active.resolutions.has(copy.id)) {
        blockers.push({
          kind: "outgoing_copy",
          itemId: copy.id,
          targetId: copy.targetId,
          baseRevision: copy.baseRevision,
          sha256: copy.sha256,
          copyPath: copy.copyPath,
          message: `Outgoing navigation/reload draft ${copy.id} requires verified save, export, or exact discard`,
        });
      }
    }
    for (const draft of this.active.profileDrafts.values()) {
      if (!this.active.resolutions.has(draft.id)) {
        blockers.push({
          kind: "profile_draft",
          itemId: draft.id,
          baseRevision: draft.baseRevision,
          sha256: draft.sha256,
          copyPath: draft.copyPath,
          message: `Persisted predecessor profile draft ${draft.id} requires verified save, export, or exact discard`,
        });
      }
    }
    return {
      ready: blockers.length === 0,
      admissionClosed: this.admissionClosed,
      blockers,
    };
  }

  /**
   * Cleanly aborts an active cutover barrier, releasing admission and read-only
   * fences and unpinning live Tabs while keeping durable recovery copies intact.
   */
  async abort(tabs) {
    const previous = this.active;
    this.active = null;
    this.admissionClosed = false;
    if (previous) {
      for (const [sessionId, app] of tabs.apps.entries()) {
        if (!this.outgoingFences.has(app.targetId)) {
          await this.setPageFence(tabs, sessionId, false, "aborted").catch(() => {});
        }
      }
    }
    return { aborted: true, admissionClosed: false };
  }
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { AsyncLocalStorage } from 'node:async_hooks';
import { randomUUID } from 'node:crypto';
import { createBrokerImapClient } from './broker-transport.mjs';
import { computeOccurrenceId } from './canonical.mjs';
import { parseMimeWithMailparser, resolveThreadId } from './html-sanitize.mjs';
import { filterUserLabels } from './imap-keywords.mjs';
import { classifyMailAuthError, isSignInEndedCode, signInEndedNotice, signInNoticeId } from './oauth-setup.mjs';

// Captured at module load outside any RPC call scope so coalesced follow-up syncs,
// IDLE loops, and post-insert mail_received emissions do not inherit an earlier
// caller's aborted or expired AsyncLocalStorage call scope.
const runDetached = AsyncLocalStorage.snapshot();
const MAX_ROUNDS = 50;

/**
 * Syncs every folder of an account. One round stops after its time budget; the folders left over follow in further
 * rounds, which nobody waits for. Answers the first round.
 */
export async function syncWhole(sync, accountId) {
  const first = await sync.syncAccount(accountId);
  void runDetached(async () => {
    let round = first;
    for (let rounds = 1; round?.deferredFolders > 0 && rounds < MAX_ROUNDS; rounds += 1) round = await sync.syncAccount(accountId);
  }).catch(() => {}); // The account says what went wrong, and the next sync goes on.
  return first;
}

const SPECIAL_USE_MAP = {
  '\\Inbox': 'inbox',
  '\\Archive': 'archive',
  '\\All': 'all',
  '\\Drafts': 'drafts',
  '\\Sent': 'sent',
  '\\Junk': 'spam',
  '\\Trash': 'trash',
};

export class MailSyncEngine {
  constructor({
    db,
    tcp,
    events,
    notifications = null,
    log,
    onChange,
    onMailReceived = null,
    onReconnect = null,
    createImapClient = null,
    syncTimeBudgetMs = 8_000,
  }) {
    this.db = db;
    this.tcp = tcp;
    this.events = events;
    this.notifications = notifications;
    this.log = log;
    this.onChange = onChange ?? (() => {});
    this.onMailReceived = onMailReceived;
    this.onReconnect = onReconnect ?? (() => {});
    this.createImapClient = createImapClient ?? ((account, opts) => createBrokerImapClient(this.tcp, account, opts));
    this.syncTimeBudgetMs = syncTimeBudgetMs;
    this.syncStates = new Map();
    this.syncClients = new Map(); // accountId -> { client, bindingId, timer }
    this.deferredFolderPaths = new Map(); // accountId -> string[]
    this.idleWatchers = new Map(); // accountId -> { stopped, client, timer }
    this.idleInitialBackoffMs = 2_000;
    this.pollTimer = null;
  }

  async syncAllAccounts() {
    const accounts = this.db.listAccounts();
    const results = [];
    for (const acc of accounts) {
      try {
        results.push(await syncWhole(this, acc.id));
      } catch (err) {
        results.push({ accountId: acc.id, ok: false, error: err?.message ?? String(err) });
      }
    }
    return results;
  }

  #isBindingCurrent(accountId, startBindingId) {
    if (!startBindingId) return true;
    const latest = this.db.getAccount(accountId);
    return Boolean(latest && latest.vaultBindingId === startBindingId);
  }

  syncAccount(accountId, onlyFolder = null) {
    let state = this.syncStates.get(accountId);
    if (!state) {
      state = { pending: null };
      this.syncStates.set(accountId, state);
      return this.#startSyncRun(accountId, onlyFolder, state);
    }
    if (!state.pending) {
      let resolve;
      let reject;
      const promise = new Promise((res, rej) => {
        resolve = res;
        reject = rej;
      });
      state.pending = { onlyFolder, promise, resolve, reject };
      return promise;
    }
    if (state.pending.onlyFolder !== onlyFolder) {
      state.pending.onlyFolder = null;
    }
    return state.pending.promise;
  }

  #startSyncRun(accountId, onlyFolder, state) {
    const runPromise = this.#runSyncAccount(accountId, onlyFolder);
    runPromise.then(
      () => this.#advanceSyncState(accountId, state),
      () => this.#advanceSyncState(accountId, state),
    );
    return runPromise;
  }

  #advanceSyncState(accountId, state) {
    const next = state.pending;
    if (!next) {
      if (this.syncStates.get(accountId) === state) {
        this.syncStates.delete(accountId);
      }
      return;
    }
    state.pending = null;
    runDetached(() => this.#startSyncRun(accountId, next.onlyFolder, state)).then(next.resolve, next.reject);
  }

  /**
   * The mail as the server has it: where Mail last saw it, then wherever a mail with its Message-ID is now.
   * A connection of its own, so a long download holds nothing else up.
   */
  async *messageSources(message) {
    const account = this.db.getAccount(message.accountId);
    const client = this.createImapClient(account, { expectedBindingId: account.vaultBindingId || null, disableAutoIdle: true });
    client.on?.('error', () => {});
    try {
      await client.connect();
      const folders = this.db.listFolders(account.id);
      const known = folders.filter((folder) => folder.path === message.folder);
      for (const folder of [...known, ...folders.filter((other) => !known.includes(other))]) {
        const lock = await client.getMailboxLock(folder.path);
        try {
          const sameNumbers = Number(client.mailbox?.uidValidity ?? 0) === folder.uidValidity;
          const uids = known.includes(folder) && message.uid > 0 && sameNumbers ? [message.uid] : [];
          if (message.messageId) uids.push(...(await client.search({ header: { 'message-id': message.messageId } }, { uid: true }) || []));
          for (const uid of new Set(uids)) {
            const found = await client.fetchOne(String(uid), { source: true }, { uid: true });
            if (found?.source) yield found.source;
          }
        } finally {
          lock.release();
        }
      }
    } finally {
      await Promise.resolve(client.logout()).catch(() => client.close());
    }
  }

  #evictSyncClient(accountId, { logout = false } = {}) {
    const entry = this.syncClients.get(accountId);
    if (!entry) return;
    this.syncClients.delete(accountId);
    if (entry.timer) clearTimeout(entry.timer);
    if (logout) {
      Promise.resolve()
        .then(() => entry.client.logout?.())
        .catch(() => entry.client.close?.());
    } else {
      try {
        entry.client.close?.();
      } catch {
        // ignore
      }
    }
  }

  #parkSyncClient(accountId, client, bindingId) {
    if (client?.usable !== true) {
      try {
        client?.close?.();
      } catch {
        // ignore
      }
      return;
    }
    const existing = this.syncClients.get(accountId);
    if (existing && existing.client !== client) {
      this.#evictSyncClient(accountId);
    } else if (existing?.timer) {
      clearTimeout(existing.timer);
    }
    const timer = setTimeout(() => {
      if (this.syncClients.get(accountId)?.client === client) {
        this.#evictSyncClient(accountId, { logout: true });
      }
    }, 4 * 60_000);
    timer.unref?.();
    this.syncClients.set(accountId, { client, bindingId, timer });
  }

  closeAllSyncClients() {
    for (const id of [...this.syncClients.keys()]) {
      this.#evictSyncClient(id);
    }
    this.deferredFolderPaths.clear();
  }

  #orderChangedFolders(accountId, changedFolders) {
    const prevDeferred = this.deferredFolderPaths.get(accountId);
    if (!prevDeferred || prevDeferred.length === 0 || changedFolders.length <= 1) {
      return changedFolders;
    }
    const byPath = new Map(changedFolders.map((folder) => [folder.path, folder]));
    const ordered = [];
    const seen = new Set();
    for (const path of prevDeferred) {
      const folder = byPath.get(path);
      if (folder && !seen.has(path)) {
        ordered.push(folder);
        seen.add(path);
      }
    }
    for (const folder of changedFolders) {
      if (!seen.has(folder.path)) {
        ordered.push(folder);
        seen.add(folder.path);
      }
    }
    return ordered;
  }

  async #runSyncAccount(accountId, onlyFolder = null, allowRetryOnStale = true) {
    const account = this.db.getAccount(accountId);
    if (!account) {
      throw new Error(`Unknown account ${accountId}`);
    }
    const startBindingId = account.vaultBindingId || '';
    const startedAtMs = Date.now();
    const wasSignInEnded = account.status === 'error' && isSignInEndedCode(account.lastErrorCode);
    this.db.setAccountStatus(accountId, 'syncing', wasSignInEnded ? account.lastErrorCode : null);
    this.onChange('sync_started', { accountId });

    let client = null;
    let reused = false;
    const cached = this.syncClients.get(accountId);
    if (cached) {
      this.syncClients.delete(accountId);
      if (cached.timer) clearTimeout(cached.timer);
      if (cached.bindingId === startBindingId && cached.client?.usable === true) {
        client = cached.client;
        reused = true;
      } else {
        try {
          cached.client?.close?.();
        } catch {
          // ignore
        }
      }
    }
    if (!client) {
      client = this.createImapClient(account, {
        expectedBindingId: startBindingId || null,
        disableAutoIdle: true,
      });
    }

    let keepClient = false;
    let closedInCatch = false;
    try {
      if (!reused) {
        await client.connect();
        // The person who just added this account waits for this, not for all of its mail.
        if (this.db.listFolders(accountId).every((folder) => !folder.uidValidity)) this.onChange('account_connected', { accountId });
      }

      // 1. Replay offline pending ops first so local state converges cleanly, reusing the
      // already-authenticated IMAP client whenever binding matches and bounding total work
      // inside the sync time budget so RPC calls do not hit DEADLINE_EXCEEDED.
      const budgetDeadlineMs = startedAtMs + this.syncTimeBudgetMs;
      const flushResult =
        (await this.flushPendingOps(accountId, client, {
          sharedBindingId: startBindingId,
          deadlineAtMs: budgetDeadlineMs,
          allowDeferFirst: !reused,
        })) ?? {};
      const flushedOps = Number(flushResult.attempted ?? 0);
      const deferredOps = Number(flushResult.deferredOps ?? 0);
      if (deferredOps > 0 || (!onlyFolder && flushedOps > 0 && Date.now() >= budgetDeadlineMs)) {
        if (startBindingId) this.db.markBindingVerified(accountId, startBindingId);
        this.db.setAccountStatus(accountId, 'connected', null);
        if ((account.status !== 'connected' || account.lastErrorCode) && typeof this.notifications?.clear === 'function') {
          Promise.resolve(this.notifications.clear([signInNoticeId(accountId)])).catch(() => {});
        }
        if (startBindingId && account.verifiedBindingId !== startBindingId) {
          try {
            this.onReconnect(accountId);
          } catch {
            // ignore
          }
        }
        this.onChange('sync_completed', { accountId, newMessages: 0, purged: 0 });
        keepClient = this.#isBindingCurrent(accountId, startBindingId) && client.usable === true;
        return {
          accountId,
          ok: true,
          newMessages: 0,
          purged: 0,
          ...(deferredOps > 0 ? { deferredOps } : { deferredFolders: 1 }),
        };
      }

      // 2. Discover folders & SPECIAL-USE attributes via ImapFlow.list().
      // Request inline STATUS when the server advertises LIST-STATUS (RFC 5819) so unchanged
      // folders can be skipped without issuing per-folder SELECT/SEARCH/FETCH round-trips.
      // Skip folder discovery for targeted single-folder syncs (e.g. IMAP IDLE push)
      // when that folder is already cached locally.
      const remoteStatusByPath = new Map();
      let foldersToSync = onlyFolder
        ? this.db
            .listFolders(accountId)
            .filter((f) => f.syncEnabled && (f.path === onlyFolder || f.specialUse === onlyFolder))
        : [];
      if (!onlyFolder || foldersToSync.length === 0) {
        const listOpts = client.capabilities?.has?.('LIST-STATUS')
          ? { statusQuery: { messages: true, uidNext: true, uidValidity: true, highestModseq: true } }
          : undefined;
        const remoteFolders = await client.list(listOpts);
        if (!this.#isBindingCurrent(accountId, startBindingId)) {
          this.deferredFolderPaths.delete(accountId);
          return { accountId, skipped: true, reason: 'rebound_during_sync' };
        }
        for (const rf of remoteFolders) {
          if (rf.flags?.has?.('\\Noselect')) continue;
          if (rf.status) {
            remoteStatusByPath.set(rf.path, rf.status);
          }
          const specialUse = rf.specialUse
            ? SPECIAL_USE_MAP[rf.specialUse] ?? null
            : rf.path.toUpperCase() === 'INBOX'
              ? 'inbox'
              : null;
          this.db.upsertFolder({
            accountId,
            path: rf.path,
            delimiter: rf.delimiter || '/',
            specialUse,
          });
        }

        foldersToSync = this.db
          .listFolders(accountId)
          .filter((f) => f.syncEnabled && (!onlyFolder || f.path === onlyFolder || f.specialUse === onlyFolder));
      }

      let totalNew = 0;
      let totalPurged = 0;
      let syncedFolders = 0;
      let deferredFolders = 0;
      const supportsCondstore = Boolean(client.capabilities?.has?.('CONDSTORE'));
      const rawChangedFolders = foldersToSync.filter(
        (folder) => !this.#isFolderUnchangedByStatus(folder, remoteStatusByPath.get(folder.path), supportsCondstore),
      );
      const changedFolders = onlyFolder
        ? rawChangedFolders
        : this.#orderChangedFolders(accountId, rawChangedFolders);
      let deferredStartIdx = -1;
      for (let idx = 0; idx < changedFolders.length; idx += 1) {
        const folder = changedFolders[idx];
        if (
          !onlyFolder &&
          (!reused || syncedFolders > 0 || flushedOps > 0) &&
          Date.now() - startedAtMs >= this.syncTimeBudgetMs
        ) {
          deferredFolders = changedFolders.length - idx;
          deferredStartIdx = idx;
          break;
        }
        try {
          const res = await this.syncFolder(account, folder, client);
          syncedFolders += 1;
          totalNew += res.newMessages;
          totalPurged += res.purged;
        } catch (folderErr) {
          const msg = String(folderErr?.responseText || folderErr?.message || '');
          const isMissingMailbox = /NONEXISTENT|TRYCREATE|doesn't exist|no such mailbox/i.test(msg);
          if (isMissingMailbox && folder.specialUse !== 'inbox' && folder.path.toUpperCase() !== 'INBOX') {
            this.log?.write?.(
              'warn',
              'skipping missing non-inbox folder during sync',
              JSON.stringify({ accountId, folder: folder.path, error: msg }),
            );
            continue;
          }
          throw folderErr;
        }
      }
      if (!onlyFolder) {
        if (deferredStartIdx >= 0) {
          this.deferredFolderPaths.set(
            accountId,
            changedFolders.slice(deferredStartIdx).map((folder) => folder.path),
          );
        } else {
          this.deferredFolderPaths.delete(accountId);
        }
      }

      if (startBindingId) this.db.markBindingVerified(accountId, startBindingId);
      this.db.setAccountStatus(accountId, 'connected', null);
      if ((account.status !== 'connected' || account.lastErrorCode) && typeof this.notifications?.clear === 'function') {
        Promise.resolve(this.notifications.clear([signInNoticeId(accountId)])).catch(() => {});
      }
      if (startBindingId && account.verifiedBindingId !== startBindingId) {
        try {
          this.onReconnect(accountId);
        } catch {
          // ignore
        }
      }
      this.onChange('sync_completed', { accountId, newMessages: totalNew, purged: totalPurged });
      keepClient = this.#isBindingCurrent(accountId, startBindingId) && client.usable === true;
      return {
        accountId,
        ok: true,
        newMessages: totalNew,
        purged: totalPurged,
        ...(deferredFolders > 0 ? { deferredFolders } : {}),
      };
    } catch (err) {
      if (reused && allowRetryOnStale && this.#isBindingCurrent(accountId, startBindingId)) {
        closedInCatch = true;
        try {
          client.close?.();
        } catch {
          // ignore
        }
        return await this.#runSyncAccount(accountId, onlyFolder, false);
      }
      const classified = classifyMailAuthError(err, {
        providerId: account.providerId || null,
        authKind: account.authKind || null,
        email: account.email || null,
      });
      const isAuthFailure = Boolean(
        classified && classified.isAuthError !== false && classified.code !== 'not_auth_error',
      );
      const typedCode = isAuthFailure
        ? classified.code
        : (err?.code || 'SYNC_FAILED');
      const latest = this.db.getAccount(accountId);
      const alreadyEnded = wasSignInEnded || isSignInEndedCode(latest?.lastErrorCode);
      const persistedCode =
        !isAuthFailure && wasSignInEnded && isSignInEndedCode(account.lastErrorCode)
          ? account.lastErrorCode
          : typedCode;
      if (isSignInEndedCode(typedCode)) this.db.clearBindingVerified(accountId);
      this.db.setAccountStatus(accountId, 'error', persistedCode);
      if (isSignInEndedCode(typedCode) && !alreadyEnded && typeof this.notifications?.raise === 'function') {
        try {
          await this.notifications.raise(signInEndedNotice(account, typedCode));
        } catch (notifyErr) {
          this.log?.write?.(
            'warn',
            'sign-in ended notification raise failed',
            JSON.stringify({ accountId, error: notifyErr?.message ?? String(notifyErr) }),
          );
        }
      }
      this.onChange('sync_failed', { accountId, code: typedCode });
      this.log?.write?.(
        'warn',
        'mail sync failed',
        JSON.stringify({
          accountId,
          code: typedCode,
          ...(isAuthFailure ? {} : { message: String(err?.message || '') }),
        }),
      );
      if (isAuthFailure) {
        const cleanErr = new Error(classified.summary || classified.title || typedCode);
        cleanErr.code = typedCode;
        cleanErr.guidance = classified;
        cleanErr.agentCard = classified.agentCard;
        throw cleanErr;
      }
      throw err;
    } finally {
      if (keepClient) {
        this.#parkSyncClient(accountId, client, startBindingId);
      } else if (!closedInCatch) {
        try {
          await client.logout();
        } catch {
          client.close?.();
        }
      }
    }
  }

  #isFolderUnchangedByStatus(folder, status, supportsCondstore) {
    if (!status) return false;
    if (!folder.uidValidity || folder.uidValidity <= 0) return false;
    const remoteUidValidity = Number(status.uidValidity ?? 0);
    const remoteUidNext = Number(status.uidNext ?? 0);
    const remoteMessages = typeof status.messages === 'number' && Number.isFinite(status.messages)
      ? status.messages
      : null;
    const remoteModseq = status.highestModseq ? String(status.highestModseq) : '0';
    if (remoteUidValidity <= 0 || remoteUidValidity !== folder.uidValidity || remoteMessages === null) {
      return false;
    }
    const cachedCount = this.db.listFolderCachedUids(folder.id).length;
    if (remoteMessages !== cachedCount) {
      return false;
    }
    // Empty folder on both server and local cache: no messages to fetch, expunge, or flag-sync,
    // even when a provider (such as Gmail) bumps HIGHESTMODSEQ account-wide.
    if (remoteMessages === 0) {
      const nextUidNext = remoteUidNext > 0 ? remoteUidNext : folder.uidNext;
      const nextModseq = remoteModseq !== '0' ? remoteModseq : folder.highestModseq;
      if (nextUidNext !== folder.uidNext || String(nextModseq) !== String(folder.highestModseq)) {
        this.db.updateFolderSyncCursor(folder.id, {
          uidValidity: folder.uidValidity,
          uidNext: nextUidNext,
          highestModseq: nextModseq,
        });
      }
      return true;
    }
    if (!supportsCondstore) return false;
    if (
      remoteUidNext <= 0 ||
      remoteUidNext !== folder.uidNext ||
      remoteModseq === '0' ||
      !folder.highestModseq ||
      folder.highestModseq === '0' ||
      remoteModseq !== String(folder.highestModseq)
    ) {
      return false;
    }
    return true;
  }

  async syncFolder(account, folder, client) {
    const isInitialBackfill = folder.uidValidity === 0;
    const prevUidValidity = folder.uidValidity;
    const prevUidNext = folder.uidNext;
    const prevHighestModseq = folder.highestModseq;

    const prevSelectedPath = client.mailbox?.path ? String(client.mailbox.path) : '';
    const wasAlreadySelected =
      prevSelectedPath === folder.path ||
      (prevSelectedPath.toUpperCase() === 'INBOX' && folder.path.toUpperCase() === 'INBOX');
    const lock = await client.getMailboxLock(folder.path);
    try {
      // ImapFlow's getMailboxLock() fast-paths an already-selected mailbox without issuing SELECT,
      // which leaves client.mailbox.{uidNext,exists,highestModseq} stale on a parked sync client.
      // Re-select explicitly to obtain authoritative mailbox metadata before cursor comparisons.
      if (wasAlreadySelected && typeof client.mailboxOpen === 'function') {
        await client.mailboxOpen(folder.path);
      }
      const mb = client.mailbox;
      const uidValidity = Number(mb?.uidValidity ?? 0);
      const uidNext = Number(mb?.uidNext ?? 1);
      const highestModseq = mb?.highestModseq ? String(mb.highestModseq) : '0';

      // UIDVALIDITY changed -> purge cached folder rows and resync cleanly.
      let resetDone = false;
      if (!isInitialBackfill && uidValidity > 0 && uidValidity !== prevUidValidity) {
        this.db.purgeFolderMessages(folder.id);
        resetDone = true;
      }

      const serverExists = typeof mb?.exists === 'number' && Number.isFinite(mb.exists) ? mb.exists : null;
      const condstoreActive = Boolean(
        client.capabilities?.has?.('CONDSTORE') &&
          !mb?.noModseq &&
          highestModseq !== '0' &&
          prevHighestModseq &&
          prevHighestModseq !== '0',
      );
      const cachedUids = !isInitialBackfill && !resetDone ? this.db.listFolderCachedUids(folder.id) : [];
      const maxCachedUid = cachedUids.length > 0 ? cachedUids[cachedUids.length - 1] : 0;
      // Guard against stale uid_next (e.g. a cursor left at 1) so already-cached UIDs are never re-downloaded.
      const effectivePrevUidNext = Math.max(prevUidNext, maxCachedUid + 1);
      const maxPossibleNew = Math.max(0, uidNext - effectivePrevUidNext);
      const hasNewUids = maxPossibleNew > 0;

      let purged = 0;
      // Offline expunge reconciliation using explicit RFC 3501 UID search-key.
      // Never purge cached messages when `client.search` returns a non-array (e.g. `false` on NO/BAD).
      // Because UIDs never reuse within a UIDVALIDITY, at most (uidNext - effectivePrevUidNext) new
      // messages can exist; when server EXISTS equals cachedCount + maxPossibleNew, 0 were expunged.
      if (!isInitialBackfill && !resetDone) {
        const definitelyNoExpunge =
          serverExists !== null && serverExists === cachedUids.length + maxPossibleNew;
        if (cachedUids.length > 0 && !definitelyNoExpunge) {
          const minUid = cachedUids[0];
          const maxUid = cachedUids[cachedUids.length - 1];
          const found = await client.search({ uid: `${minUid}:${maxUid}` }, { uid: true });
          if (Array.isArray(found)) {
            const serverUids = new Set(found);
            const expunged = cachedUids.filter((u) => !serverUids.has(u));
            if (expunged.length > 0) {
              purged += this.db.purgeExpungedUids(folder.id, expunged);
            }
          } else {
            this.log?.write?.(
              'warn',
              'skipping expunge reconciliation after non-array IMAP SEARCH response',
              JSON.stringify({ accountId: account.id, folder: folder.path }),
            );
          }
        }
      }

      // Incremental flag deltas on surviving cached messages.
      // When CONDSTORE HIGHESTMODSEQ is unchanged, no flags changed since the last sync.
      if (!isInitialBackfill && !resetDone && !(condstoreActive && highestModseq === prevHighestModseq)) {
        const remainingUids = this.db.listFolderCachedUids(folder.id);
        if (remainingUids.length > 0) {
          const range = `${remainingUids[0]}:${remainingUids[remainingUids.length - 1]}`;
          const fetchOpts = { uid: true };
          if (condstoreActive) {
            fetchOpts.changedSince = BigInt(prevHighestModseq);
          }
          for await (const upd of client.fetch(range, { uid: true, flags: true, modseq: true }, fetchOpts)) {
            const row = this.db.db
              .prepare('SELECT id FROM messages WHERE folder_id = ? AND uid = ?')
              .get(folder.id, upd.uid);
            if (row) {
              this.db.updateMessageFlags(row.id, [...(upd.flags ?? [])]);
            }
          }
        }
      }

      // Fetch new UIDs (initial backfill capped at localFolderSize, incremental from effectivePrevUidNext:*).
      const maxCount = account.syncSettings?.localFolderSize ?? 250;
      const batchSize = 25;
      const cachedUidSet = !isInitialBackfill && !resetDone
        ? new Set(this.db.listFolderCachedUids(folder.id))
        : new Set();
      let uidsToFetch = [];
      if (isInitialBackfill || resetDone) {
        const all = await client.search({ all: true }, { uid: true });
        const sorted = (Array.isArray(all) ? all : []).sort((a, b) => a - b);
        uidsToFetch = sorted.slice(-maxCount);
      } else if (hasNewUids) {
        if (maxPossibleNew <= batchSize) {
          for (let u = effectivePrevUidNext; u < uidNext; u += 1) {
            if (!cachedUidSet.has(u)) uidsToFetch.push(u);
          }
        } else {
          const found = await client.search({ uid: `${effectivePrevUidNext}:*` }, { uid: true });
          uidsToFetch = (Array.isArray(found) ? found : [])
            .filter((u) => u >= effectivePrevUidNext && !cachedUidSet.has(u))
            .sort((a, b) => a - b);
        }
      }

      let newMessages = 0;
      for (let i = 0; i < uidsToFetch.length; i += batchSize) {
        const slice = uidsToFetch.slice(i, i + batchSize);
        if (slice.length === 0) continue;
        for await (const item of client.fetch(
          slice.join(','),
          { uid: true, flags: true, size: true, modseq: true, source: true },
          { uid: true },
        )) {
          if (!item.source) continue;
          if (!isInitialBackfill && !resetDone && cachedUidSet.has(item.uid)) continue;
          const startBindingId = account.vaultBindingId || '';
          if (!this.#isBindingCurrent(account.id, startBindingId)) {
            return { newMessages, purged };
          }
          const parsed = await parseMimeWithMailparser(item.source);
          if (!this.#isBindingCurrent(account.id, startBindingId)) {
            return { newMessages, purged };
          }
          const occurredAtMs = Date.now();
          const occurrenceId = computeOccurrenceId(
            account.id,
            folder.id,
            uidValidity,
            item.uid,
            account.vaultBindingId || '',
            occurredAtMs,
          );
          const digestTail = occurrenceId.split('.')[2] || occurrenceId;
          const msgId = `msg-${digestTail.slice(0, 24)}`;
          const threadId = resolveThreadId(this.db, account.id, parsed);
          const flags = [...(item.flags ?? [])];
          const labels = filterUserLabels([
            ...[...(item.labels ?? [])].map((l) => String(l)),
            ...flags,
          ]);

          const upserted = this.db.upsertMessage(
            {
              id: msgId,
              occurrenceId,
              accountId: account.id,
              folderId: folder.id,
              uid: item.uid,
              modseq: item.modseq ? String(item.modseq) : '0',
              messageId: parsed.messageId,
              inReplyTo: parsed.inReplyTo,
              references: parsed.references,
              threadId,
              subject: parsed.subject,
              from: parsed.from,
              to: parsed.to,
              cc: parsed.cc,
              bcc: parsed.bcc,
              dateMs: parsed.dateMs,
              arrivalMs: occurredAtMs,
              snippet: parsed.snippet,
              flags,
              labels,
              hasAttachments: parsed.attachments.some((a) => !a.isInline),
              sizeBytes: item.size || item.source.length,
              listUnsubscribe: parsed.listUnsubscribe,
            },
            {
              textBody: parsed.textBody,
              htmlBody: parsed.htmlBody,
              rawHeaders: parsed.rawHeaders,
            },
            parsed.attachments,
          );
          if (upserted.inserted) {
            newMessages += 1;

            // Evaluate standing rules and emit `mail_received` only for newly inserted rows
            // using the persisted id/occurrenceId (suppressed during initial backfill and updates).
            if (!isInitialBackfill && !resetDone) {
              await runDetached(() =>
                this.emitMailReceived(account, folder, {
                  id: upserted.id,
                  occurrenceId: upserted.occurrenceId,
                  occurredAtMs,
                  threadId,
                  parsed,
                }),
              );
            }
          }
        }
      }

      this.db.updateFolderSyncCursor(folder.id, {
        uidValidity,
        uidNext,
        highestModseq,
      });
      return { newMessages, purged };
    } finally {
      lock.release();
    }
  }

  /**
   * Maintains a background `ImapFlow` IDLE session on the account's INBOX so
   * incoming messages trigger an immediate incremental sync (`mail/M1-SYNC-PUSH`).
   */
  startIdle(accountId, folderPath = 'INBOX') {
    if (this.idleWatchers.has(accountId)) return;
    const initialBackoffMs = Math.max(10, Number(this.idleInitialBackoffMs) || 2_000);
    const state = { stopped: false, client: null, timer: null, backoffMs: initialBackoffMs };
    this.idleWatchers.set(accountId, state);

    const runLoop = async () => {
      let needsReconnectSync = false;
      while (!state.stopped) {
        const account = this.db.getAccount(accountId);
        if (!account) break;
        const idleBindingId = account.vaultBindingId || '';
        const client = this.createImapClient(account, {
          expectedBindingId: idleBindingId || null,
        });
        state.client = client;
        try {
          client.on('error', () => {
            // Reconnect handled by loop catch/finally.
          });
          await client.connect();
          if (idleBindingId) this.db.markBindingVerified(accountId, idleBindingId);
          // Re-read status after connect: never overwrite an active initial or catch-up sync
          // back to 'connected' while syncAccount is still downloading mail.
          const current = this.db.getAccount(accountId) ?? account;
          if (
            !this.syncStates.has(accountId) &&
            current.status !== 'syncing' &&
            (current.status !== 'connected' || current.lastErrorCode)
          ) {
            this.db.setAccountStatus(accountId, 'connected', null);
            if (typeof this.notifications?.clear === 'function') {
              Promise.resolve(this.notifications.clear([signInNoticeId(accountId)])).catch(() => {});
            }
          }
          state.backoffMs = initialBackoffMs;
          try {
            this.onReconnect(accountId);
          } catch (err) {
            this.log?.write?.(
              'debug',
              'IMAP IDLE reconnect hook failed',
              JSON.stringify({ accountId, error: err?.message ?? String(err) }),
            );
          }
          if (needsReconnectSync && !state.stopped) {
            needsReconnectSync = false;
            this.syncAccount(accountId).catch((err) => {
              this.log?.write?.(
                'debug',
                'IMAP IDLE reconnect catch-up sync failed',
                JSON.stringify({ accountId, error: err?.message ?? String(err) }),
              );
            });
          }
          const lock = await client.getMailboxLock(folderPath);
          try {
            const onChange = () => {
              if (!state.stopped) {
                this.syncAccount(accountId, folderPath).catch((err) => {
                  this.log?.write?.(
                    'debug',
                    'IMAP IDLE incremental sync failed',
                    JSON.stringify({ accountId, error: err?.message ?? String(err) }),
                  );
                });
              }
            };
            client.on('exists', onChange);
            client.on('expunge', onChange);
            client.on('flags', onChange);
            while (!state.stopped && client.usable) {
              await client.idle();
            }
          } finally {
            lock.release();
          }
          if (!state.stopped) {
            needsReconnectSync = true;
          }
        } catch (err) {
          needsReconnectSync = true;
          if (!state.stopped) {
            this.log?.write?.(
              'debug',
              'IMAP IDLE reconnect',
              JSON.stringify({ accountId, error: err?.message ?? String(err) }),
            );
          }
        } finally {
          state.client = null;
          try {
            client.close();
          } catch {
            // ignore
          }
        }
        if (state.stopped) break;
        const delay = state.backoffMs;
        state.backoffMs = Math.min(state.backoffMs * 2, 60_000);
        await new Promise((resolve) => {
          state.timer = setTimeout(resolve, delay);
          state.timer.unref?.();
        });
        state.timer = null;
      }
    };

    runDetached(() => runLoop()).catch(() => {});
  }

  stopIdle(accountId) {
    this.#evictSyncClient(accountId);
    const state = this.idleWatchers.get(accountId);
    if (!state) return;
    state.stopped = true;
    this.idleWatchers.delete(accountId);
    if (state.timer) clearTimeout(state.timer);
    try {
      state.client?.close();
    } catch {
      // ignore
    }
  }

  stopAllIdle() {
    for (const id of [...this.idleWatchers.keys()]) {
      this.stopIdle(id);
    }
    this.closeAllSyncClients();
  }

  startPeriodicPoll() {
    if (this.pollTimer) return;
    const prefs = this.db.getPreferences?.() ?? {};
    const minutes = Math.max(1, Number(prefs.pollIntervalMinutes ?? 5) || 5);
    this.pollTimer = setInterval(() => {
      runDetached(() => this.syncAllAccounts()).catch(() => {});
    }, minutes * 60_000);
    this.pollTimer.unref?.();
  }

  stopPeriodicPoll() {
    if (this.pollTimer) {
      clearInterval(this.pollTimer);
      this.pollTimer = null;
    }
  }

  async emitMailReceived(account, folder, { id, occurrenceId, occurredAtMs, threadId, parsed }) {
    const fromAddr = parsed.from?.address || '';
    const fromDisplay = parsed.from?.name ? `${parsed.from.name} <${fromAddr}>` : fromAddr;
    const fromDomain = fromAddr.includes('@') ? fromAddr.split('@')[1].toLowerCase() : '';
    const hasAttachment = parsed.attachments.some((a) => !a.isInline);
    const text = `${fromDisplay || 'Unknown'}: ${parsed.subject || '(no subject)'}\nmessage_id=${id} account=${account.id} folder=${folder.path}`;
    const payload = {
      account: account.id,
      accountId: account.id,
      folder: folder.path,
      folderSpecialUse: folder.specialUse || null,
      messageId: id,
      occurrenceId,
      threadId,
      from: fromDisplay,
      fromDomain,
      from_domain: fromDomain,
      to: Array.isArray(parsed.to) ? parsed.to : [],
      is_important: false,
      subject: parsed.subject || '',
      snippet: parsed.snippet || '',
      dateMs: parsed.dateMs,
      hasAttachment,
      hasAttachments: hasAttachment,
      text,
    };
    const payloadJson = JSON.stringify(payload);
    try {
      // 1. Always run durable standing rules on new live mail (deduped by (rule_id, occurrenceId))
      // regardless of whether Notification Center alerts are muted for this folder.
      if (typeof this.onMailReceived === 'function') {
        await this.onMailReceived(payload);
      }
      if (!folder.notifyEnabled) return;
      // 1b. Raise a Notification Center App card (default Center only; respects per-App rule).
      // Keep notification formatting/raise errors isolated so existing events.publish and
      // automation events.emit fanout still execute even for long or unusual subjects.
      if (typeof this.notifications?.raise === 'function') {
        try {
          const sender = parsed.from?.name || fromAddr || 'New mail';
          const subject = parsed.subject || '(no subject)';
          const title = formatNotificationTitle(sender, subject);
          await this.notifications.raise({
            itemId: id,
            title,
            body: parsed.snippet || null,
            itemData: {
              accountId: account.id,
              folder: folder.path,
              messageId: id,
              threadId,
            },
          });
        } catch (notifyErr) {
          this.log?.write?.(
            'warn',
            'mail notification raise failed',
            JSON.stringify({ messageId: id, error: notifyErr?.message ?? String(notifyErr) }),
          );
        }
      }
      if (!this.events) return;
      // 2. Publish to Notification Center for person-only subscribers (option-filtered, deduped by occurrenceId).
      if (typeof this.events.publish === 'function') {
        await this.events.publish({
          eventName: 'mail_received',
          eventVersion: 1,
          occurrenceId,
          occurredAtMs,
          payload: payloadJson,
        });
      }
      // 3. Fan out to subscribed Agent/Workflow automations with the exact same occurrenceId.
      if (typeof this.events.emit === 'function') {
        const automations = typeof this.events.automations === 'function'
          ? await this.events.automations()
          : [];
        const matching = (Array.isArray(automations) ? automations : []).filter(
          (a) => (a.eventName === 'mail_received' || a.event === 'mail_received') && a.status !== 'paused',
        );
        for (const target of matching) {
          const automationId = target.automationId || target.id;
          if (!automationId) continue;
          await this.events.emit({
            automationId,
            occurrenceId,
            eventVersion: 1,
            occurredAtMs,
            payload: payloadJson,
            invocation: { prompt: text, artifacts: [] },
          });
        }
      }
    } catch (err) {
      this.log?.write?.(
        'warn',
        'failed to emit mail_received',
        JSON.stringify({ occurrenceId, error: err?.message ?? String(err) }),
      );
    }
  }

  async flushPendingOps(
    accountId,
    sharedClient = null,
    { sharedBindingId = '', deadlineAtMs = null, allowDeferFirst = false } = {},
  ) {
    const account = this.db.getAccount(accountId);
    if (!account) return { attempted: 0, deferredOps: 0 };
    const ops = this.db.listPendingOps(accountId);
    const effectiveSharedBinding = sharedBindingId || account.vaultBindingId || '';
    let attempted = 0;
    let deferredOps = 0;
    let sharedClientBroken = false;
    for (let idx = 0; idx < ops.length; idx += 1) {
      const op = ops[idx];
      if (deadlineAtMs !== null && (attempted > 0 || allowDeferFirst) && Date.now() >= deadlineAtMs) {
        deferredOps = ops.length - idx;
        break;
      }
      const sourceBindingId = op.payload?.sourceBindingId || '';
      if (sourceBindingId && account.vaultBindingId && sourceBindingId !== account.vaultBindingId) {
        this.#dropStalePendingOp(op, 'stale_binding');
        this.onChange('pending_op_dropped_binding', { opId: op.id, opType: op.opType });
        continue;
      }
      // Atomically claim pending -> running before any async network call so a concurrent
      // mailUndo cannot cancel-and-restore locally while the server mutation still runs.
      if (!this.db.claimPendingOpForRun(op.id)) {
        continue;
      }
      // Local-only label ops with no folder/UID targets settle without an IMAP connection.
      if (
        op.opType === 'label' &&
        !op.payload?.folderPath &&
        !(op.payload?.uids?.length > 0) &&
        !(op.payload?.pendingMessageIds?.length > 0)
      ) {
        this.db.markPendingOpDone(op.id);
        continue;
      }
      attempted += 1;
      // Reuse the active sync IMAP client when its binding matches this op; otherwise open
      // a dedicated binding-pinned connection with auto-IDLE disabled so rebind races fail
      // cleanly with `BINDING_MISMATCH`.
      const canReuseShared = Boolean(
        sharedClient &&
          !sharedClientBroken &&
          sharedClient.usable === true &&
          (!sourceBindingId || sourceBindingId === effectiveSharedBinding) &&
          this.#isBindingCurrent(accountId, effectiveSharedBinding),
      );
      const opClient = canReuseShared
        ? sharedClient
        : this.createImapClient(account, {
            expectedBindingId: sourceBindingId || account.vaultBindingId || null,
            disableAutoIdle: true,
          });
      try {
        if (!canReuseShared) {
          await opClient.connect();
        }
        if (op.opType === 'flag') {
          const { addFlags, removeFlags } = op.payload;
          const { groups, stillPendingIds } = this.#resolvePerFolderTargets(op);
          if (!groups.length || (!addFlags?.length && !removeFlags?.length)) {
            if (stillPendingIds.length > 0 && (addFlags?.length || removeFlags?.length)) {
              this.db.requeuePendingOpWithPayload(op.id, {
                ...op.payload,
                uids: [],
                pendingMessageIds: stillPendingIds,
              });
              continue;
            }
            this.db.markPendingOpDone(op.id);
            continue;
          }
          let appliedGroups = 0;
          let staleGroups = 0;
          for (const group of groups) {
            const lock = await opClient.getMailboxLock(group.folderPath);
            try {
              const currentUidValidity = Number(opClient.mailbox?.uidValidity ?? 0);
              if (group.uidValidity && currentUidValidity && currentUidValidity !== group.uidValidity) {
                staleGroups += 1;
                this.onChange('pending_op_dropped_uid_validity', { opId: op.id, folderPath: group.folderPath });
                continue;
              }
              const seq = group.uids.join(',');
              if (addFlags?.length) {
                const res = await opClient.messageFlagsAdd(seq, addFlags, { uid: true });
                if (res === false) {
                  const err = new Error(`IMAP STORE +FLAGS returned false in ${group.folderPath}`);
                  err.code = 'IMAP_FLAG_FAILED';
                  throw err;
                }
              }
              if (removeFlags?.length) {
                const res = await opClient.messageFlagsRemove(seq, removeFlags, { uid: true });
                if (res === false) {
                  const err = new Error(`IMAP STORE -FLAGS returned false in ${group.folderPath}`);
                  err.code = 'IMAP_FLAG_FAILED';
                  throw err;
                }
              }
              appliedGroups += 1;
            } finally {
              lock.release();
            }
          }
          if (appliedGroups === 0 && staleGroups > 0 && stillPendingIds.length === 0) {
            this.db.markPendingOpStale(op.id, 'stale_uid_validity');
            continue;
          }
          const freshAfterFlag = this.db.getPendingOp(op.id);
          if (freshAfterFlag?.status === 'undo_requested' && op.inverse?.opType === 'restore_flags') {
            this.#enqueueDeferredInverseFlag(accountId, op);
            this.db.markPendingOpUndoCompleted(op.id);
            continue;
          }
          if (stillPendingIds.length > 0) {
            this.db.requeuePendingOpWithPayload(op.id, {
              ...op.payload,
              uids: [],
              pendingMessageIds: stillPendingIds,
            });
            continue;
          }
        } else if (op.opType === 'label') {
          const { addLabels = [], removeLabels = [] } = op.payload;
          const { groups, stillPendingIds } = this.#resolvePerFolderTargets(op);
          if (!groups.length || (!addLabels.length && !removeLabels.length)) {
            if (stillPendingIds.length > 0 && (addLabels.length || removeLabels.length)) {
              this.db.requeuePendingOpWithPayload(op.id, {
                ...op.payload,
                uids: [],
                pendingMessageIds: stillPendingIds,
              });
              continue;
            }
            this.db.markPendingOpDone(op.id);
            continue;
          }
          let appliedGroups = 0;
          let staleGroups = 0;
          const useLabels = Boolean(opClient.capabilities?.has?.('X-GM-EXT-1'));
          const flagOpts = useLabels ? { uid: true, useLabels: true } : { uid: true };
          for (const group of groups) {
            const lock = await opClient.getMailboxLock(group.folderPath);
            try {
              const currentUidValidity = Number(opClient.mailbox?.uidValidity ?? 0);
              if (group.uidValidity && currentUidValidity && currentUidValidity !== group.uidValidity) {
                staleGroups += 1;
                this.onChange('pending_op_dropped_uid_validity', { opId: op.id, folderPath: group.folderPath });
                continue;
              }
              const seq = group.uids.join(',');
              if (addLabels.length) {
                const res = await opClient.messageFlagsAdd(seq, addLabels, flagOpts);
                if (res === false) {
                  const err = new Error(`IMAP label add returned false in ${group.folderPath}`);
                  err.code = 'IMAP_LABEL_FAILED';
                  throw err;
                }
              }
              if (removeLabels.length) {
                const res = await opClient.messageFlagsRemove(seq, removeLabels, flagOpts);
                if (res === false) {
                  const err = new Error(`IMAP label remove returned false in ${group.folderPath}`);
                  err.code = 'IMAP_LABEL_FAILED';
                  throw err;
                }
              }
              appliedGroups += 1;
            } finally {
              lock.release();
            }
          }
          if (appliedGroups === 0 && staleGroups > 0 && stillPendingIds.length === 0) {
            this.db.markPendingOpStale(op.id, 'stale_uid_validity');
            continue;
          }
          const freshAfterLabel = this.db.getPendingOp(op.id);
          if (freshAfterLabel?.status === 'undo_requested' && op.inverse?.opType === 'restore_labels') {
            this.#enqueueDeferredInverseLabel(accountId, op);
            this.db.markPendingOpUndoCompleted(op.id);
            continue;
          }
          if (stillPendingIds.length > 0) {
            this.db.requeuePendingOpWithPayload(op.id, {
              ...op.payload,
              uids: [],
              pendingMessageIds: stillPendingIds,
            });
            continue;
          }
        } else if (op.opType === 'move') {
          const { sourceFolder, sourceUidValidity, targetFolder, targetFolderId, uids, items = [] } = op.payload;
          if (!uids?.length) {
            this.db.markPendingOpDone(op.id);
            continue;
          }
          const lock = await opClient.getMailboxLock(sourceFolder);
          let moveRes = null;
          try {
            const currentUidValidity = Number(opClient.mailbox?.uidValidity ?? 0);
            if (sourceUidValidity && currentUidValidity && currentUidValidity !== sourceUidValidity) {
              this.#dropStalePendingOp(op, 'stale_uid_validity');
              this.onChange('pending_op_dropped_uid_validity', { opId: op.id, folderPath: sourceFolder });
              continue;
            }
            moveRes = await opClient.messageMove(uids.join(','), targetFolder, { uid: true });
            if (!moveRes) {
              const err = new Error(`IMAP MOVE from ${sourceFolder} to ${targetFolder} returned false`);
              err.code = 'IMAP_MOVE_FAILED';
              throw err;
            }
          } finally {
            lock.release();
          }
          // Reconcile destination UIDs from IMAP COPYUID/MOVE uidMap ONLY when the local row
          // still holds `(targetFolderId, tempUid)` — never overwrite a row moved elsewhere.
          const uidMap = moveRes?.uidMap;
          const lookupNewUid = (oldUid) => {
            if (!uidMap) return null;
            if (uidMap instanceof Map) {
              const v = uidMap.get(oldUid) ?? uidMap.get(String(oldUid));
              return Number(v) > 0 ? Number(v) : null;
            }
            const v = uidMap[oldUid] ?? uidMap[String(oldUid)];
            return Number(v) > 0 ? Number(v) : null;
          };
          const movedUids = {};
          const touched = new Set();
          for (const item of items) {
            const newUid = lookupNewUid(item.sourceUid);
            if (newUid) {
              if (targetFolderId && typeof item.tempUid === 'number') {
                this.db.db
                  .prepare('UPDATE messages SET uid = ? WHERE id = ? AND folder_id = ? AND uid = ?')
                  .run(newUid, item.messageId, targetFolderId, item.tempUid);
              } else {
                this.db.db
                  .prepare('UPDATE messages SET uid = ? WHERE id = ? AND uid <= 0')
                  .run(newUid, item.messageId);
              }
              movedUids[item.messageId] = newUid;
            } else {
              // Server succeeded without COPYUID: delete temporary negative-UID row + FTS entry
              // so next sync populates the real destination row without creating a duplicate.
              const row = this.db.getMessageById(item.messageId);
              if (row && Number(row.uid) <= 0 && (!targetFolderId || row.folderId === targetFolderId)) {
                this.db.db
                  .prepare('DELETE FROM messages WHERE id = ? AND folder_id = ? AND uid <= 0')
                  .run(item.messageId, row.folderId);
                this.db.db.prepare('DELETE FROM messages_fts WHERE message_pk = ?').run(item.messageId);
                touched.add(row.folderId);
              }
            }
          }
          for (const fid of touched) this.db.recomputeFolderCounts(fid);
          if (op.inverse && Object.keys(movedUids).length > 0) {
            this.db.updatePendingOpInverse(op.id, { ...op.inverse, movedUids });
          }
          // If mailUndo arrived while this move was running, enqueue the inverse server move now.
          const freshAfterMove = this.db.getPendingOp(op.id);
          if (freshAfterMove?.status === 'undo_requested') {
            this.#enqueueDeferredInverseMove(accountId, op, movedUids);
          }
        } else if (op.opType === 'delete_permanent') {
          const { folderPath, sourceUidValidity, uids } = op.payload;
          if (!uids?.length) {
            this.db.markPendingOpDone(op.id);
            continue;
          }
          const lock = await opClient.getMailboxLock(folderPath);
          try {
            const currentUidValidity = Number(opClient.mailbox?.uidValidity ?? 0);
            if (sourceUidValidity && currentUidValidity && currentUidValidity !== sourceUidValidity) {
              this.db.markPendingOpStale(op.id, 'stale_uid_validity');
              this.onChange('pending_op_dropped_uid_validity', { opId: op.id, folderPath });
              continue;
            }
            const delRes = await opClient.messageDelete(uids.join(','), { uid: true });
            if (delRes === false) {
              const err = new Error(`IMAP DELETE returned false in ${folderPath}`);
              err.code = 'IMAP_DELETE_FAILED';
              throw err;
            }
          } finally {
            lock.release();
          }
        }
        this.db.markPendingOpDone(op.id);
      } catch (err) {
        if (canReuseShared && opClient.usable !== true) {
          sharedClientBroken = true;
        }
        if (String(err?.code ?? '').toUpperCase() === 'BINDING_MISMATCH') {
          this.#dropStalePendingOp(op, 'stale_binding');
          this.onChange('pending_op_dropped_binding', { opId: op.id, opType: op.opType });
        } else {
          const fresh = this.db.getPendingOp(op.id);
          if (fresh?.status === 'undo_requested') {
            // Undo was requested while this op was running, and the server call failed:
            // cancel the op and restore the local row back to its original folder/UID or flags.
            this.db.restoreLocalOpInverse(fresh);
            this.db.cancelPendingOpAny(op.id);
          } else {
            // Return running op to pending so next sync retries cleanly.
            this.db.requeueRunningPendingOp(op.id);
          }
          this.log?.write?.(
            'warn',
            'pending op replay failed',
            JSON.stringify({ opId: op.id, opType: op.opType, error: err?.message ?? String(err) }),
          );
        }
      } finally {
        if (!canReuseShared) {
          try {
            await opClient.logout();
          } catch {
            opClient.close?.();
          }
        }
      }
    }
    return { attempted, deferredOps };
  }

  #resolvePerFolderTargets(op) {
    const {
      folderPath,
      sourceUidValidity = 0,
      uids = [],
      pendingMessageIds = [],
    } = op.payload;
    const byFolder = new Map();
    const addTarget = (path, uidValidity, uid) => {
      if (!path || !(Number(uid) > 0)) return;
      if (!byFolder.has(path)) {
        byFolder.set(path, {
          folderPath: path,
          uidValidity: Number(uidValidity || 0),
          uids: new Set(),
        });
      }
      const entry = byFolder.get(path);
      entry.uids.add(Number(uid));
      if (!entry.uidValidity && uidValidity) {
        entry.uidValidity = Number(uidValidity);
      }
    };

    for (const u of uids) {
      if (Number(u) > 0) addTarget(folderPath, sourceUidValidity, u);
    }

    const stillPendingIds = [];
    for (const mid of pendingMessageIds) {
      const cur = this.db.getMessageById(mid);
      if (!cur) continue;
      if (Number(cur.uid) > 0 && cur.folder) {
        const folderRow = this.db.getFolderByPath(cur.accountId, cur.folder);
        const curUidValidity = folderRow?.uid_validity ? Number(folderRow.uid_validity) : 0;
        addTarget(cur.folder, curUidValidity, Number(cur.uid));
      } else if (Number(cur.uid) <= 0) {
        stillPendingIds.push(mid);
      }
    }

    return {
      groups: [...byFolder.values()].map((g) => ({
        folderPath: g.folderPath,
        uidValidity: g.uidValidity,
        uids: [...g.uids],
      })),
      stillPendingIds,
    };
  }

  #dropStalePendingOp(op, reason) {
    if (op.opType === 'move') {
      const touched = new Set();
      for (const item of op.payload?.items ?? []) {
        const row = this.db.getMessageById(item.messageId);
        if (row && Number(row.uid) <= 0) {
          this.db.db.prepare('DELETE FROM messages WHERE id = ? AND uid <= 0').run(item.messageId);
          touched.add(row.folderId);
        }
      }
      for (const fid of touched) this.db.recomputeFolderCounts(fid);
    }
    this.db.markPendingOpStale(op.id, reason);
  }

  #enqueueDeferredInverseMove(accountId, op, movedUids) {
    const account = this.db.getAccount(accountId);
    const sourceFolderPath = op.inverse?.sourceFolder;
    const sourceFolderId = op.inverse?.sourceFolderId;
    const targetFolderPath = op.inverse?.targetFolder;
    const targetFolderId = op.inverse?.targetFolderId;
    if (!sourceFolderPath || !sourceFolderId || !targetFolderPath) return;
    const targetFolderRow = this.db.getFolderByPath(accountId, targetFolderPath);
    const uids = [];
    const messageIds = [];
    const items = [];
    const touched = new Set([sourceFolderId]);
    if (targetFolderId) touched.add(targetFolderId);
    this.db.db.exec('BEGIN IMMEDIATE');
    try {
      for (const mid of op.inverse?.messageIds ?? []) {
        const destUid = Number(movedUids?.[mid]);
        if (!(destUid > 0)) continue;
        const tempUid = this.db.nextLocalTempUid(sourceFolderId);
        this.db.db
          .prepare('UPDATE messages SET folder_id = ?, uid = ? WHERE id = ?')
          .run(sourceFolderId, tempUid, mid);
        uids.push(destUid);
        messageIds.push(mid);
        items.push({
          messageId: mid,
          sourceFolderId: targetFolderId,
          sourceUid: destUid,
          tempUid,
        });
      }
      if (uids.length > 0) {
        this.db.recordPendingOp({
          id: `op-${randomUUID().slice(0, 12)}`,
          accountId,
          opType: 'move',
          payload: {
            accountId,
            sourceBindingId: account?.vaultBindingId ?? '',
            sourceFolderId: targetFolderId,
            sourceFolder: targetFolderPath,
            sourceUidValidity: targetFolderRow?.uid_validity ? Number(targetFolderRow.uid_validity) : 0,
            targetFolderId: sourceFolderId,
            targetFolder: sourceFolderPath,
            uids,
            messageIds,
            items,
          },
          inverse: {},
          undoToken: null,
        });
      }
      for (const fid of touched) this.db.recomputeFolderCounts(fid);
      this.db.db.exec('COMMIT');
    } catch (err) {
      this.db.db.exec('ROLLBACK');
      throw err;
    }
  }

  #enqueueDeferredInverseFlag(accountId, op) {
    const account = this.db.getAccount(accountId);
    for (const item of op.inverse?.items ?? []) {
      const cur = this.db.getMessageById(item.messageId);
      if (!cur) continue;
      const prevSet = new Set(item.flags ?? []);
      const curSet = new Set(cur.flags ?? []);
      const addFlags = [...prevSet].filter((f) => !curSet.has(f));
      const removeFlags = [...curSet].filter((f) => !prevSet.has(f));
      this.db.updateMessageFlags(item.messageId, item.flags ?? []);
      if ((addFlags.length || removeFlags.length) && Number(cur.uid) > 0) {
        const folderRow = this.db.getFolderByPath(cur.accountId, cur.folder);
        this.db.recordPendingOp({
          id: `op-${randomUUID().slice(0, 12)}`,
          accountId: cur.accountId,
          opType: 'flag',
          payload: {
            accountId: cur.accountId,
            sourceBindingId: account?.vaultBindingId ?? '',
            folderPath: cur.folder,
            sourceUidValidity: folderRow?.uid_validity ? Number(folderRow.uid_validity) : 0,
            uids: [cur.uid],
            addFlags,
            removeFlags,
          },
          inverse: {},
          undoToken: null,
        });
      }
    }
  }

  #enqueueDeferredInverseLabel(accountId, op) {
    const account = this.db.getAccount(accountId);
    for (const item of op.inverse?.items ?? []) {
      const cur = this.db.getMessageById(item.messageId);
      if (!cur) continue;
      const prevSet = new Set(item.labels ?? []);
      const curSet = new Set(cur.labels ?? []);
      const addLabels = [...prevSet].filter((l) => !curSet.has(l));
      const removeLabels = [...curSet].filter((l) => !prevSet.has(l));
      this.db.updateMessageLabels(item.messageId, item.labels ?? []);
      if ((addLabels.length || removeLabels.length) && Number(cur.uid) > 0) {
        const folderRow = this.db.getFolderByPath(cur.accountId, cur.folder);
        this.db.recordPendingOp({
          id: `op-${randomUUID().slice(0, 12)}`,
          accountId: cur.accountId,
          opType: 'label',
          payload: {
            accountId: cur.accountId,
            sourceBindingId: account?.vaultBindingId ?? '',
            folderPath: cur.folder,
            sourceUidValidity: folderRow?.uid_validity ? Number(folderRow.uid_validity) : 0,
            uids: [cur.uid],
            addLabels,
            removeLabels,
          },
          inverse: {},
          undoToken: null,
        });
      }
    }
  }
}

const MAX_NOTIFICATION_TITLE_BYTES = 256;

export function formatNotificationTitle(sender, subject) {
  const clean = `${sender || 'New mail'}: ${subject || '(no subject)'}`
    .replace(/[\r\n\t]+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
  const base = clean || 'New mail';
  if (Buffer.byteLength(base, 'utf8') <= MAX_NOTIFICATION_TITLE_BYTES) {
    return base;
  }
  const ellipsis = '…';
  const budget = MAX_NOTIFICATION_TITLE_BYTES - Buffer.byteLength(ellipsis, 'utf8');
  let out = '';
  let used = 0;
  for (const ch of base) {
    const len = Buffer.byteLength(ch, 'utf8');
    if (used + len > budget) break;
    out += ch;
    used += len;
  }
  return `${out.trimEnd()}${ellipsis}`;
}

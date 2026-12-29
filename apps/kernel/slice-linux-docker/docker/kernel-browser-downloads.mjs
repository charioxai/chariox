// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: one CDP download spool, with completed files owned by a Room.
import { constants } from 'node:fs';
import { mkdir, open, rename, rm, unlink, chmod } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import path from 'node:path';
import { userInfo } from 'node:os';
import { assertBrowserDownloadHeadroom } from './browser-controller-files.mjs';

const identity = value => typeof value === 'string' && /^[A-Za-z0-9_-]{1,128}$/.test(value);
const bytes = value => Number.isSafeInteger(value) && value >= 0 ? value : 0;
const safeName = suggested => {
  const name = path.basename(String(suggested ?? '').replaceAll('\\', '/')).replace(/[\x00-\x1f\x7f]/g, '').trim();
  let filename = '';
  for (const char of name) {
    if (Buffer.byteLength(filename + char) > 255) break;
    filename += char;
  }
  return !filename || filename === '.' || filename === '..' ? 'download' : filename;
};
const sessionKey = session => createHash('sha256').update(session).digest('hex');
const failure = (code, message) => Object.assign(new Error(message), {code});
const COPY_CHUNK_BYTES = 64 * 1024;
const OPEN_SOURCE_FLAGS = constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0) | (constants.O_NONBLOCK ?? 0);
const OPEN_DEST_FLAGS = constants.O_WRONLY | constants.O_CREAT | constants.O_EXCL | (constants.O_NOFOLLOW ?? 0);

async function copyFromHandle(src, destination, expectedBytes) {
  let dst = null;
  try {
    dst = await open(destination, OPEN_DEST_FLAGS, 0o600);
    const buffer = Buffer.allocUnsafe(Math.min(Math.max(expectedBytes, 1), COPY_CHUNK_BYTES));
    let written = 0;
    while (true) {
      const { bytesRead } = await src.read(buffer, 0, buffer.length, null);
      if (bytesRead === 0) break;
      if (written + bytesRead > expectedBytes) throw failure('download_file_invalid', 'download file is unavailable');
      let offset = 0;
      while (offset < bytesRead) {
        const result = await dst.write(buffer, offset, bytesRead - offset);
        offset += result.bytesWritten;
      }
      written += bytesRead;
    }
    if (written !== expectedBytes) throw failure('download_file_invalid', 'download file is unavailable');
    await dst.chmod(0o600);
  } catch (error) {
    if (dst) {
      await dst.close().catch(() => {});
      dst = null;
      await unlink(destination).catch(() => {});
    }
    throw error;
  } finally {
    if (dst) await dst.close();
  }
}

// Row 2414: when Chrome runs under the unprivileged browserUser account, renaming its
// spool file preserves browserUser ownership on a 0600 inode, which confined agents
// (running under the kernel UID with dropped CAP_DAC_OVERRIDE) cannot read. Copy from
// an O_NOFOLLOW handle into a fresh kernel-owned 0600 file and unlink the spool entry.
async function publishDownload(source, destination, expectedBytes, { copyOwned }) {
  let src = await open(source, OPEN_SOURCE_FLAGS);
  try {
    const metadata = await src.stat();
    if (!metadata.isFile() || metadata.size !== expectedBytes) {
      throw failure('download_file_invalid', 'download file is unavailable');
    }
    const needsOwnedCopy = copyOwned || (typeof process.geteuid === 'function' && metadata.uid !== process.geteuid());
    if (needsOwnedCopy) {
      await copyFromHandle(src, destination, expectedBytes);
      await src.close();
      src = null;
      await unlink(source);
      return;
    }
    await src.close();
    src = null;
    try {
      await rename(source, destination);
    } catch (error) {
      if (error.code !== 'EXDEV') throw error;
      src = await open(source, OPEN_SOURCE_FLAGS);
      const retryMeta = await src.stat();
      if (!retryMeta.isFile() || retryMeta.size !== expectedBytes) {
        throw failure('download_file_invalid', 'download file is unavailable');
      }
      await copyFromHandle(src, destination, expectedBytes);
      await src.close();
      src = null;
      await unlink(source);
      return;
    }
    await chmod(destination, 0o600);
  } finally {
    if (src) await src.close().catch(() => {});
  }
}

export class HostDownloads {
  constructor({ ownerRoot, notify, completed, maxFileBytes = 256 * 1024 * 1024, maxSessionBytes = 1024 * 1024 * 1024 } = {}) {
    if (typeof ownerRoot !== 'string' || !ownerRoot) throw new Error('browser download owner root required');
    this.directory = path.join(userInfo().homedir, '.local/share/chariox/browser-downloads', sessionKey(ownerRoot));
    this.root = this.directory;
    this.notify = notify ?? (() => {});
    this.completed = completed ?? (() => {});
    this.maxFileBytes = maxFileBytes;
    this.maxSessionBytes = maxSessionBytes;
    this.records = new Map();
    this.bindings = new Map();
    this.endedSessions = new Set();
    this.pending = new Set();
  }
  async start(connection, browser) {
    this.off?.(); this.off = null;
    await this.settle();
    this.records.clear(); this.bindings.clear(); this.endedSessions.clear(); this.rejection = null;
    // Use the OS account's data directory, never cwd, TMPDIR or protected CHARIOX_HOME.
    this.root = this.directory;
    // A replacement controller retires the stopped browser's transient artifacts too.
    await rm(this.root, {recursive:true,force:true});
    await mkdir(this.root, {recursive:true,mode:0o700});
    this.spool = connection.browserUser ? await connection.browserUser.directory('incoming') : path.join(this.root, 'incoming');
    await mkdir(this.spool, {mode:0o700,recursive:true});
    await assertBrowserDownloadHeadroom({downloadDirectory:this.spool});
    this.connection = connection;
    this.browser = browser;
    browser.downloadDirectory = this.spool;
    this.off = connection.subscribe(message => this.observe(message));
    await connection.send('Browser.setDownloadBehavior', {behavior:'allowAndName',downloadPath:this.spool,eventsEnabled:true});
  }
  bind(tab, session) {
    if (typeof session === 'string' && session) this.bindings.set(tab.target_id, {tab_id:tab.tab_id,session});
  }
  track(promise) {
    this.pending.add(promise);
    promise.finally(() => this.pending.delete(promise)).catch(() => {});
    return promise;
  }
  async settle() { while (this.pending.size) await Promise.all([...this.pending]); }
  observe({method,params = {}}) {
    const guid = params.guid;
    if (!identity(guid)) return;
    if (method === 'Browser.downloadWillBegin') {
      if (this.records.has(guid)) return;
      const target = this.browser.targetsByFrame?.get(params.frameId);
      const binding = this.bindings.get(target) ?? {tab_id:null,session:"browser-viewer"};
      const name = safeName(params.suggestedFilename);
      const record = {download_id:guid,...binding,name,state:'in_progress',bytes:0,path:null,reserved:0,reason:null};
      if (this.records.size >= 200) {
        // Keep one bounded refusal receipt so reaching the record cap is visible in state.
        this.rejection = {...record,state:'failed',reason:'download_count_limit'};
        this.track(this.connection.send('Browser.cancelDownload',{guid}).catch(() => {
          record.reason = 'cancellation_failed';
        }).then(() => this.removeBytes(record)));
        this.notify();
        return;
      }
      this.records.set(guid, record);
      if (this.endedSessions.has(binding.session)) { record.reason = 'session_ended'; this.track(this.requestCancel(record)); }
      this.notify();
    }
    if (method !== 'Browser.downloadProgress') return;
    const record = this.records.get(guid);
    if (!record || record.state !== 'in_progress' || record.finishing) return;
    record.bytes = Math.max(record.bytes,bytes(params.receivedBytes));
    record.reserved = Math.max(record.bytes,bytes(params.totalBytes));
    const total = [...this.records.values()].filter(other => other.session === record.session && ['in_progress','done'].includes(other.state)).reduce((sum,other) => sum + other.reserved,0);
    const reason = record.reserved > this.maxFileBytes ? 'file_size_limit' : total > this.maxSessionBytes ? 'session_size_limit' : null;
    if (reason && !record.reason) {
      record.reason = reason;
      if (params.state === 'inProgress') this.track(this.requestCancel(record));
    }
    if (params.state === 'completed' || params.state === 'canceled') {
      record.finishing = true;
      this.track(this.finish(record,params.state));
    }
    this.notify();
  }
  async requestCancel(record) {
    try { await this.connection.send('Browser.cancelDownload',{guid:record.download_id}); }
    catch { record.reason = 'cancellation_failed'; this.notify(); }
  }
  async removeBytes(record) {
    if (!this.spool) return;
    await Promise.all(['','.crdownload'].map(suffix => rm(path.join(this.spool,record.download_id + suffix),{force:true})));
  }
  async finish(record, state) {
    try {
      if (state === 'completed' && !record.reason) {
        const source = path.join(this.spool, record.download_id);
        const directory = path.join(this.root, sessionKey(record.session), record.download_id);
        await mkdir(directory, { recursive: true, mode: 0o700 });
        const destination = path.join(directory, record.name);
        await publishDownload(source, destination, record.bytes, { copyOwned: Boolean(this.connection?.browserUser) });
        record.path = destination;
        record.state = 'done';
        this.completed();
      } else {
        await this.removeBytes(record);
        record.state = record.reason === 'cancelled' ? 'cancelled' : 'failed';
        record.reason ??= 'interrupted';
      }
    } catch {
      record.state = 'failed'; record.reason = 'storage_unavailable'; record.path = null;
      await this.removeBytes(record);
    } finally { record.finishing = false; this.notify(); }
  }
  completedFor(session) {
    return [...this.records.values()]
      .filter(record => record.session === session && record.state === 'done' && record.path)
      .map(({download_id,name,path}) => ({download_id,name,path}));
  }
  state() {
    return [...this.records.values(),...(this.rejection ? [this.rejection] : [])].filter(record => record.tab_id !== null).map(({download_id,tab_id,name,state,bytes,path,reason}) => ({download_id,tab_id,name,state,bytes,path,...(reason ? {reason} : {})}));
  }
  async cancel(guid, tab) {
    const record = this.records.get(guid);
    if (!record || record.tab_id !== tab) throw failure('browser_download_invalid','download does not belong to this tab; read state');
    if (record.state !== 'in_progress' || record.finishing) throw failure('browser_download_not_active','download is no longer active; read state');
    const previous = record.reason;
    record.reason ??= 'cancelled';
    try { await this.connection.send('Browser.cancelDownload',{guid}); }
    catch (error) { record.reason = previous; throw error; }
    return {download_id:guid,cancellation_requested:true};
  }
  async cleanupSession(session) {
    this.endedSessions.add(session);
    if (this.rejection?.session === session) this.rejection = null;
    const root = this.root;
    const records = [...this.records.values()].filter(record => record.session === session);
    for (const record of records) {
      if (record.state === 'in_progress' && !record.finishing) {
        record.reason ??= 'session_ended';
        try { await this.connection?.send('Browser.cancelDownload',{guid:record.download_id}); }
        catch { /* best-effort cancel when Chromium already finished or disconnected */ }
      }
    }
    await this.settle();
    for (const record of records) { await this.removeBytes(record); this.records.delete(record.download_id); }
    if (root) await rm(path.join(root,sessionKey(session)),{recursive:true,force:true});
    this.completed();
    this.notify();
  }
  async close() {
    this.off?.(); this.off = null;
    await this.settle();
    if (this.spool && this.spool !== path.join(this.root ?? '', 'incoming')) await rm(this.spool,{recursive:true,force:true});
    if (this.root) await rm(this.root,{recursive:true,force:true});
    this.root = null; this.spool = null; this.connection = null; this.records.clear(); this.bindings.clear(); this.endedSessions.clear(); this.rejection = null;
    this.completed();
  }
}

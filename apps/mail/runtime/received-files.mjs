import { createHash } from 'node:crypto';
import fs from 'node:fs';
import { AsyncLocalStorage } from 'node:async_hooks';
import { sha256Hex } from './canonical.mjs';
import { parseMimeWithMailparser } from './html-sanitize.mjs';

const READ_BYTES = 120 * 1024;
const UNUSED_AFTER_MS = 24 * 60 * 60 * 1000;
// A call has a time limit, a large file on a slow connection may need longer: the page asks again.
const ANSWER_WITHIN_MS = 15_000;
// The download outlives the call that started it.
const outsideTheCall = AsyncLocalStorage.snapshot();

const failed = (code, message, retryable = false) => Object.assign(new Error(message), { code, retryable });

/**
 * The files of received mail. Mail keeps only their names; the content stays on the mail server until the person wants
 * it, and then becomes a staged part, like a file the person attaches.
 */
export class ReceivedFiles {
  constructor({ db, sync, log = null, now = Date.now, answerWithinMs = ANSWER_WITHIN_MS }) {
    this.db = db;
    this.sync = sync;
    this.log = log;
    this.now = now;
    this.answerWithinMs = answerWithinMs;
    this.downloads = new Map();
  }

  /** `{ part }`, or `{ pending: true }` while the download still runs. */
  async fetch({ messageId, attachmentId }) {
    const message = this.db.getMessageById(messageId);
    const file = this.db.getMessageAttachments(messageId).find((attachment) => attachment.id === attachmentId);
    if (!message || !file) throw failed('NOT_FOUND', 'This file is no longer in Mail.');
    const stagedPartId = `received-${createHash('sha256').update(`${message.id}\0${file.id}`).digest('hex').slice(0, 32)}`;
    const part = {
      id: stagedPartId,
      stagedPartId,
      filename: file.filename,
      contentType: file.contentType,
      disposition: 'attachment',
      sizeBytes: file.sizeBytes,
      sha256: file.sha256,
    };
    if (this.#holds(stagedPartId, file.sha256)) return { part };
    let download = this.downloads.get(stagedPartId);
    if (!download) {
      download = outsideTheCall(() => this.#download(message, file, stagedPartId)).finally(() => this.downloads.delete(stagedPartId));
      this.downloads.set(stagedPartId, download);
    }
    let timer;
    const late = new Promise((resolve) => { timer = setTimeout(resolve, this.answerWithinMs, true); });
    try {
      return (await Promise.race([download, late])) === true ? { pending: true } : { part };
    } finally {
      clearTimeout(timer);
      // A download nobody waits for any more is asked about again; its error is told then.
      download.catch(() => {});
    }
  }

  read({ stagedPartId, offset }) {
    const file = this.#path(stagedPartId);
    if (!/^received-[0-9a-f]{32}$/.test(stagedPartId) || !fs.existsSync(file)) throw failed('NOT_FOUND', 'This file is no longer in Mail.');
    const fd = fs.openSync(file, 'r');
    try {
      const chunk = Buffer.alloc(READ_BYTES);
      const length = fs.readSync(fd, chunk, 0, READ_BYTES, offset);
      return { dataBase64: chunk.toString('base64', 0, length), final: offset + length >= fs.fstatSync(fd).size };
    } finally {
      fs.closeSync(fd);
    }
  }

  /** Files no draft and no waiting mail needs any more. */
  prune() {
    const used = this.db.stagedPartIdsInUse();
    for (const name of fs.readdirSync(this.db.blobsDir)) {
      if (!name.endsWith('.bin') || used.has(name.slice(0, -4))) continue;
      const file = `${this.db.blobsDir}/${name}`;
      if (this.now() - fs.statSync(file).mtimeMs > UNUSED_AFTER_MS) fs.rmSync(file, { force: true });
    }
  }

  #path(stagedPartId) {
    return `${this.db.blobsDir}/${stagedPartId}.bin`;
  }

  #holds(stagedPartId, sha256) {
    const file = this.#path(stagedPartId);
    if (!fs.existsSync(file)) return false;
    const content = fs.readFileSync(file);
    if (sha256Hex(content) !== sha256) return false;
    // Written again, it is not among the old ones the next `prune` takes away: an App may not change the time alone.
    this.#keep(stagedPartId, content);
    return true;
  }

  #keep(stagedPartId, content) {
    const arriving = `${this.#path(stagedPartId)}.part`;
    fs.writeFileSync(arriving, content);
    fs.renameSync(arriving, this.#path(stagedPartId));
  }

  async #download(message, file, stagedPartId) {
    this.prune();
    try {
      for await (const source of this.sync.messageSources(message)) {
        const { attachments } = await parseMimeWithMailparser(source);
        const found = attachments.find((attachment) => attachment.sha256 === file.sha256);
        if (!found) continue;
        this.#keep(stagedPartId, found.content);
        return;
      }
    } catch (error) {
      this.log?.write('warn', 'received file not fetched', JSON.stringify({ messageId: message.id, code: error?.code, error: error?.message ?? String(error) }));
      if (error?.code === 'ENOSPC') throw failed('NO_SPACE', 'Mail has no space left for this file. Delete drafts with large files first.');
      throw failed('FILE_NOT_FETCHED', 'The mail server cannot be reached right now. Try again in a moment.', true);
    }
    throw failed('FILE_NOT_ON_SERVER', 'The mail server no longer has this file.');
  }
}

// The files of a received mail. Their content comes from the mail server when the person wants it.

/** The file as a staged part, ready to be saved or forwarded. The machine answers `pending` while a large one still comes. */
export async function fetchReceivedFile(callBackend, messageId, attachmentId) {
  for (;;) {
    const { part } = await callBackend('mail_attachment_fetch', { messageId, attachmentId });
    if (part) return part;
  }
}

/** All files of a mail, also those past the first page Mail reads with it. */
export async function listReceivedFiles(callBackend, message) {
  const files = [...(message.attachments ?? [])];
  let next = message.attachments ? message.nextAttachmentOffset ?? null : 0;
  while (next !== null) {
    const [page] = (await callBackend('mail_read', { messageId: message.id, attachmentOffset: next, attachmentLimit: 100, bodyLimit: 1, htmlLimit: 1 })).messages;
    files.push(...(page?.attachments ?? []));
    next = page?.nextAttachmentOffset ?? null;
  }
  return files;
}

/**
 * Saves one file where the person's downloads go. `host.save_file` comes first: it needs the person's press, which no
 * longer counts once the content is here.
 */
export async function saveReceivedFile(callBackend, messageId, file) {
  const { saveId } = await callBackend('host.save_file', { name: file.filename });
  const { stagedPartId } = await fetchReceivedFile(callBackend, messageId, file.id);
  for (let offset = 0; ;) {
    const { dataBase64, final } = await callBackend('mail_attachment_read', { stagedPartId, offset });
    const { saved } = await callBackend('host.save_file', { saveId, dataBase64, ...(final ? { final: true } : {}) });
    if (final) return saved;
    offset += atob(dataBase64).length;
  }
}

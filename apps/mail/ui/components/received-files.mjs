// The files of a received mail. Their content comes from the mail server when the person wants it.

/** The file as a staged part, ready to be saved or forwarded. The machine answers `pending` while a large one still comes. */
export async function fetchReceivedFile(callBackend, messageId, attachmentId) {
  for (;;) {
    const { part } = await callBackend('mail_attachment_fetch', { messageId, attachmentId });
    if (part) return part;
  }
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

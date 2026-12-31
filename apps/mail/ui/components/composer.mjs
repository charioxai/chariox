/**
 * Composer & Outbox Recovery Drawer Component
 * Covers: ACC-05, ACC-06, CMP-01..CMP-09, M1-OFFLINE outbox recovery states.
 * - From identity selector with per-identity signature (above/below quote)
 * - To/Cc/Bcc address chips with correspondent autocomplete
 * - Plain / Rich HTML editor toggle
 * - Chunked attachment staging (`mail_attachment_stage` <= 256 KiB chunks) + drag-and-drop
 * - Autosave drafts + `chariox.view.beforeUpdate` flush serialization
 * - Outbox recovery drawer (`paused_rebind`, `partial_failure`, `uncertain`, `queued`, `failed`)
 */
import { askWebAddress } from './action-modal.mjs';
import { createCharioxMenu } from './menu.mjs';
import { describeSending } from './outbox-words.mjs';
import { fetchReceivedFile, listReceivedFiles } from './received-files.mjs';
import {
  MAX_DRAFT_SNAPSHOT_BYTES,
  buildOutboxReconcileInput,
  composeBodyWithSignatureAndQuote,
  formatBytes,
  getOutboxActionsForRow,
  isEmailAddress,
  normalizeSenderEmail,
  quotable,
  readAddresses,
  stageAttachmentChunks,
} from './utils.mjs';

function createChipField(containerEl, inputEl, datalistId, onChange) {
  let chips = [];

  function renderChips() {
    const existing = containerEl.querySelectorAll('.addr-chip');
    existing.forEach((n) => n.remove());
    for (const addr of chips) {
      const span = document.createElement('span');
      span.className = 'addr-chip';
      if (isEmailAddress(addr)) span.textContent = addr;
      else {
        // Pressed, it goes back into the field to be corrected.
        const wrong = document.createElement('button');
        wrong.type = 'button';
        wrong.textContent = addr;
        wrong.title = 'Not an email address. Press to correct it.';
        wrong.setAttribute('aria-label', `Correct ${addr}, not an email address`);
        wrong.addEventListener('click', () => {
          chips = chips.filter((c) => c !== addr);
          renderChips();
          inputEl.value = addr;
          inputEl.focus();
          onChange();
        });
        span.classList.add('invalid');
        span.append(wrong);
      }
      const rm = document.createElement('button');
      rm.type = 'button';
      rm.textContent = '×';
      rm.setAttribute('aria-label', `Remove ${addr}`);
      rm.addEventListener('click', () => {
        chips = chips.filter((c) => c !== addr);
        renderChips();
        onChange();
      });
      span.append(rm);
      containerEl.insertBefore(span, inputEl);
    }
  }

  function commitInput() {
    const raw = inputEl.value.trim();
    if (!raw) return;
    for (const p of readAddresses(raw)) {
      if (!chips.includes(p)) chips.push(p);
    }
    inputEl.value = '';
    renderChips();
    onChange();
  }

  if (datalistId) inputEl.setAttribute('list', datalistId);
  inputEl.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' || e.key === ',' || e.key === ';') {
      e.preventDefault();
      commitInput();
    } else if (e.key === 'Backspace' && !inputEl.value && chips.length > 0) {
      chips.pop();
      renderChips();
      onChange();
    }
  });
  inputEl.addEventListener('blur', commitInput);

  return {
    getValues() {
      commitInput();
      return [...chips];
    },
    /** Without the address the person is still typing. */
    finished: () => [...chips],
    isTyping: () => inputEl.value.trim() !== '',
    setValues(values = []) {
      chips = [...new Set(values.map((v) => String(v || '').trim()).filter(Boolean))];
      inputEl.value = '';
      renderChips();
    },
  };
}

const AUTOSAVE_PAUSE_MS = 1500;
const AUTOSAVE_LATEST_MS = 6000;

export function createComposerController({
  modalEl,
  titleEl,
  identityBtnEl,
  identityMenuEl,
  toWrapEl,
  toInputEl,
  ccWrapEl,
  ccInputEl,
  bccWrapEl,
  bccInputEl,
  subjectInputEl,
  modeToggleBtnEl,
  formatBarEl,
  plainTextareaEl,
  htmlEditorEl,
  dropzoneEl,
  fileInputEl,
  attachmentsEl,
  readReceiptEl,
  scheduleInputEl,
  autosaveStatusEl,
  problemEl,
  noticeEl,
  correspondentDatalistEl,
  saveDraftBtnEl,
  discardBtnEl,
  sendBtnEl,
  closeBtnEl,
  outboxModalEl,
  outboxListEl,
  outboxFlushBtnEl,
  outboxCloseBtnEl,
  micBtnEl,
  dictationBarEl,
  dictationLabelEl,
  dictationStopBtnEl,
  dictationErrorEl,
  dictationErrorTextEl,
  dictationErrorDismissBtnEl,
  dictation,
  callBackend,
  callbacks,
}) {
  let isOpen = false;
  let dirty = false;
  let edits = 0;
  let opened = 0;
  let typingSince = 0;
  let saving = Promise.resolve();
  let autosaveTimer = null;
  let fieldProblem = null;
  let activeDraftId = null;
  let activeDraftVersion = 0;
  let replyContext = { inReplyTo: null, references: [], replyToMessageId: null, replyAll: false };
  let isHtmlMode = false;
  // [{ stagedPartId, filename, contentType, disposition, sizeBytes }]; a file of a received mail has `from`, and no
  // `stagedPartId` until its content is here.
  let stagedParts = [];
  let listing = null;
  let availableIdentities = [];
  let selectedIdentity = null;
  let wantedSender = {};
  const identityMenu = createCharioxMenu({
    triggerEl: identityBtnEl,
    menuEl: identityMenuEl,
    onSelect(item) {
      selectIdentity(item);
      markDirty();
    },
  });

  const toField = createChipField(toWrapEl, toInputEl, correspondentDatalistEl?.id, () => edited(toWrapEl));
  const ccField = createChipField(ccWrapEl, ccInputEl, correspondentDatalistEl?.id, () => edited(ccWrapEl));
  const bccField = createChipField(bccWrapEl, bccInputEl, correspondentDatalistEl?.id, () => edited(bccWrapEl));

  /** What is going on, in a word or two beside the title. */
  function showStatus(text) {
    if (!autosaveStatusEl) return;
    autosaveStatusEl.textContent = text;
    autosaveStatusEl.title = text;
  }

  /** What went wrong: under the field it is about, or above the buttons. It stays until it is put right. */
  function showProblem(text, fieldEl = null) {
    clearFieldProblem();
    if (problemEl) problemEl.textContent = fieldEl ? '' : text;
    if (!text) return;
    showStatus('');
    if (!fieldEl) return;
    const line = document.createElement('span');
    line.className = 'field-error';
    line.setAttribute('role', 'alert');
    line.textContent = text;
    fieldEl.after(line);
    fieldProblem = { fieldEl, line };
    fieldEl.parentElement?.scrollIntoView?.({ block: 'nearest' });
  }

  function clearFieldProblem() {
    fieldProblem?.line.remove();
    fieldProblem = null;
  }

  function edited(fieldEl) {
    if (fieldProblem?.fieldEl === fieldEl) clearFieldProblem();
    markDirty();
  }

  function setDirty(value) {
    dirty = value;
    callbacks.onUnsavedChanges?.(value);
  }

  // Addresses of received mail, and before them the people of the person's contacts that match what is typed.
  let correspondents = [];
  let suggestTimer = null;
  let suggestedFor = 0;

  function showSuggestions(people = []) {
    if (!correspondentDatalistEl) return;
    const named = new Map(people.map((person) => [person.address.toLowerCase(), person]));
    const others = correspondents.filter((address) => !named.has(address.toLowerCase()));
    correspondentDatalistEl.replaceChildren(
      ...[...named.values(), ...others.map((address) => ({ address }))].slice(0, 100).map(({ name, address }) => {
        const opt = document.createElement('option');
        opt.value = address;
        if (name) opt.label = name;
        return opt;
      }),
    );
  }

  function suggestPeople(event) {
    const query = event.target.value.trim();
    const asked = ++suggestedFor;
    clearTimeout(suggestTimer);
    if (!query) {
      showSuggestions();
      return;
    }
    suggestTimer = setTimeout(async () => {
      const found = await Promise.resolve(callBackend('mail_people', { query })).catch(() => null);
      // An answer to what was typed before is late.
      if (asked === suggestedFor) showSuggestions(found?.people);
    }, 150);
  }
  for (const input of [toInputEl, ccInputEl, bccInputEl]) input?.addEventListener('input', suggestPeople);

  function markDirty() {
    edits += 1;
    if (!dirty || !autosaveTimer) typingSince = Date.now();
    setDirty(true);
    showStatus('Not saved yet');
    clearTimeout(autosaveTimer);
    // After a pause, and every few seconds while the person goes on typing.
    autosaveTimer = setTimeout(() => void saveUnsaved({ whileTyping: true }), Math.max(0, Math.min(AUTOSAVE_PAUSE_MS, typingSince + AUTOSAVE_LATEST_MS - Date.now())));
  }

  /** Saves what is typed and not saved yet. False when the machine did not take it. */
  async function saveUnsaved({ whileTyping = false } = {}) {
    clearTimeout(autosaveTimer);
    autosaveTimer = null;
    if (!isOpen || !dirty || !selectedIdentity) return true;
    try {
      await saveDraft({ silent: true, whileTyping });
      return !filesMissing();
    } catch {
      return false;
    }
  }

  subjectInputEl?.addEventListener('input', markDirty);
  plainTextareaEl?.addEventListener('input', () => { clearDictationError(); nextPlainCaret = null; markDirty(); });
  plainTextareaEl?.addEventListener('click', () => { nextPlainCaret = null; });
  plainTextareaEl?.addEventListener('keyup', () => { nextPlainCaret = null; });
  plainTextareaEl?.addEventListener('select', () => { nextPlainCaret = null; });
  htmlEditorEl?.addEventListener('input', () => { clearDictationError(); dictationHtmlRange = null; markDirty(); });
  htmlEditorEl?.addEventListener('click', () => { dictationHtmlRange = null; });
  htmlEditorEl?.addEventListener('keyup', () => { dictationHtmlRange = null; });

  let dictationPhase = 'idle';
  let dictationPending = false;
  let dictationAnchor = null;
  let nextPlainCaret = null;
  let dictationHtmlRange = null;

  function isCompactPhone() {
    return Boolean(typeof window !== 'undefined' && window.matchMedia?.('(max-width: 767px)')?.matches);
  }

  function clearDictationError() {
    if (dictationErrorTextEl) dictationErrorTextEl.textContent = '';
    dictationErrorEl?.classList.add('hidden');
  }

  function showDictationError(message) {
    if (!message) { clearDictationError(); return; }
    if (dictationErrorTextEl) dictationErrorTextEl.textContent = message;
    dictationErrorEl?.classList.remove('hidden');
  }

  function resetDictationState() {
    dictationPending = false;
    dictationAnchor = null;
    nextPlainCaret = null;
    dictationHtmlRange = null;
    syncDictationUi('idle');
    clearDictationError();
  }

  function insertWordsIntoText(existing, anchor, rawWords) {
    const words = String(rawWords || '').trim();
    if (!words) return { text: existing, cursor: anchor?.start ?? existing.length };
    const start = Math.max(0, Math.min(anchor?.start ?? existing.length, existing.length));
    const end = Math.max(start, Math.min(anchor?.end ?? start, existing.length));
    const before = existing.slice(0, start);
    const after = existing.slice(end);
    const needSpaceBefore = before.length > 0 && !/[\s(\[{“‘"']$/.test(before) && !/^[,.;:!?)\]}]/.test(words);
    const needSpaceAfter = after.length > 0 && !/^[\s,.;:!?)\]}]/.test(after);
    const prefix = `${before}${needSpaceBefore ? ' ' : ''}${words}`;
    return { text: `${prefix}${needSpaceAfter ? ' ' : ''}${after}`, cursor: prefix.length };
  }

  function captureHtmlRange() {
    if (!htmlEditorEl || typeof window === 'undefined' || typeof window.getSelection !== 'function') return null;
    const sel = window.getSelection();
    if (!sel || sel.rangeCount === 0) return null;
    const range = sel.getRangeAt(0);
    const container = range.commonAncestorContainer;
    if (htmlEditorEl.contains?.(container) || container === htmlEditorEl) {
      return range.cloneRange();
    }
    return null;
  }

  function insertWordsIntoHtmlEditor(rawWords) {
    const words = String(rawWords || '').trim();
    if (!words || !htmlEditorEl) return;
    const doc = htmlEditorEl.ownerDocument ?? (typeof document !== 'undefined' ? document : null);
    if (!doc || typeof doc.createTextNode !== 'function') {
      const base = htmlEditorEl.innerText || htmlEditorEl.textContent || '';
      htmlEditorEl.textContent = insertWordsIntoText(base, dictationAnchor, words).text;
      return;
    }
    let range = dictationHtmlRange;
    if (range && !(htmlEditorEl.contains?.(range.startContainer) || range.startContainer === htmlEditorEl)) {
      range = null;
    }
    if (range) {
      const beforeRange = doc.createRange();
      beforeRange.selectNodeContents(htmlEditorEl);
      beforeRange.setEnd(range.startContainer, range.startOffset);
      const before = beforeRange.toString();
      const afterRange = doc.createRange();
      afterRange.selectNodeContents(htmlEditorEl);
      afterRange.setStart(range.endContainer, range.endOffset);
      const after = afterRange.toString();
      const needSpaceBefore = before.length > 0 && !/[\s(\[{“‘"']$/.test(before) && !/^[,.;:!?)\]}]/.test(words);
      const needSpaceAfter = after.length > 0 && !/^[\s,.;:!?)\]}]/.test(after);
      const textNode = doc.createTextNode(`${needSpaceBefore ? ' ' : ''}${words}${needSpaceAfter ? ' ' : ''}`);
      range.deleteContents();
      range.insertNode(textNode);
      const nextRange = doc.createRange();
      nextRange.setStartAfter(textNode);
      nextRange.collapse(true);
      dictationHtmlRange = nextRange;
      if (!isCompactPhone() && doc.activeElement === htmlEditorEl && typeof window?.getSelection === 'function') {
        const sel = window.getSelection();
        sel?.removeAllRanges();
        sel?.addRange(nextRange);
      }
      return;
    }
    const existing = htmlEditorEl.textContent || '';
    const needSpaceBefore = existing.length > 0 && !/[\s(\[{“‘"']$/.test(existing) && !/^[,.;:!?)\]}]/.test(words);
    const textNode = doc.createTextNode(`${needSpaceBefore ? ' ' : ''}${words}`);
    const lastChild = htmlEditorEl.lastElementChild;
    const targetParent = lastChild && /^(P|DIV|LI|SPAN)$/.test(lastChild.tagName) ? lastChild : htmlEditorEl;
    targetParent.appendChild(textNode);
    if (typeof doc.createRange === 'function') {
      const nextRange = doc.createRange();
      nextRange.setStartAfter(textNode);
      nextRange.collapse(true);
      dictationHtmlRange = nextRange;
    }
  }

  function syncDictationUi(phase) {
    dictationPhase = phase;
    const listening = phase === 'listening';
    const transcribing = phase === 'transcribing';
    const label = listening ? 'Stop microphone' : transcribing ? 'Transcribing' : 'Use microphone';
    if (micBtnEl) {
      micBtnEl.dataset.dictationPhase = phase;
      micBtnEl.setAttribute('aria-label', label);
      micBtnEl.setAttribute('aria-pressed', String(listening));
      if (transcribing) micBtnEl.setAttribute('aria-busy', 'true');
      else micBtnEl.removeAttribute('aria-busy');
    }
    if (dictationBarEl) {
      dictationBarEl.dataset.dictationStatus = phase === 'idle' ? '' : phase;
      dictationBarEl.classList.toggle('hidden', phase === 'idle');
    }
    if (dictationLabelEl) {
      dictationLabelEl.textContent = listening ? 'Listening…' : transcribing ? 'Transcribing…' : '';
    }
    dictationStopBtnEl?.classList.toggle('hidden', !listening);
  }

  function handleDictationEvent(event) {
    if (!event || typeof event !== 'object') return;
    if (!isOpen) {
      if (event.phase === 'listening' || event.phase === 'transcribing') {
        dictationPending = false;
        void Promise.resolve(dictation?.cancel?.()).catch(() => {});
      }
      return;
    }
    if (event.phase === 'idle' || event.phase === 'listening' || event.phase === 'transcribing') {
      dictationPending = false;
      syncDictationUi(event.phase);
      if (event.phase === 'listening') clearDictationError();
    }
    if (typeof event.words === 'string' && event.words.trim()) {
      clearDictationError();
      if (isHtmlMode && htmlEditorEl) {
        insertWordsIntoHtmlEditor(event.words);
      } else if (plainTextareaEl) {
        const inserted = insertWordsIntoText(plainTextareaEl.value, dictationAnchor, event.words);
        plainTextareaEl.value = inserted.text;
        nextPlainCaret = inserted.cursor;
        const doc = plainTextareaEl.ownerDocument ?? (typeof document !== 'undefined' ? document : null);
        if (!isCompactPhone() && doc?.activeElement === plainTextareaEl) {
          plainTextareaEl.setSelectionRange?.(inserted.cursor, inserted.cursor);
        }
      }
      dictationAnchor = null;
      markDirty();
    }
    if (typeof event.error === 'string' && event.error.trim()) {
      dictationPending = false;
      showDictationError(event.error.trim());
    } else if (event.error === null) {
      clearDictationError();
    }
  }

  dictation?.onEvent?.(handleDictationEvent);

  dictationErrorDismissBtnEl?.addEventListener('click', clearDictationError);
  dictationStopBtnEl?.addEventListener('click', () => {
    void Promise.resolve(dictation?.stop?.()).catch((err) => showDictationError(err?.message || 'Dictation could not stop.'));
  });
  micBtnEl?.addEventListener('click', () => {
    if (!isOpen) return;
    clearDictationError();
    if (!dictation?.toggle) {
      showDictationError('Dictation is unavailable in this window.');
      return;
    }
    if (dictationPhase === 'idle') {
      dictationPending = true;
      if (isHtmlMode && htmlEditorEl) {
        if (!dictationHtmlRange) {
          const currentRange = captureHtmlRange();
          if (currentRange) dictationHtmlRange = currentRange;
        }
        const len = (htmlEditorEl.innerText || htmlEditorEl.textContent || '').length;
        dictationAnchor = { start: len, end: len };
      } else if (plainTextareaEl) {
        if (nextPlainCaret !== null) {
          const clamped = Math.max(0, Math.min(nextPlainCaret, plainTextareaEl.value.length));
          dictationAnchor = { start: clamped, end: clamped };
        } else {
          dictationAnchor = {
            start: plainTextareaEl.selectionStart ?? plainTextareaEl.value.length,
            end: plainTextareaEl.selectionEnd ?? plainTextareaEl.value.length,
          };
        }
      }
    }
    if (isCompactPhone()) {
      plainTextareaEl?.blur?.();
      htmlEditorEl?.blur?.();
      subjectInputEl?.blur?.();
      toInputEl?.blur?.();
      ccInputEl?.blur?.();
      bccInputEl?.blur?.();
      const active = typeof document !== 'undefined' ? document.activeElement : null;
      if (active && active !== micBtnEl && typeof active.blur === 'function') active.blur();
    } else if (!isHtmlMode) {
      plainTextareaEl?.focus?.();
    }
    void Promise.resolve(dictation.toggle()).catch((err) => {
      dictationPending = false;
      showDictationError(err?.message || 'Dictation could not start.');
    });
  });

  modeToggleBtnEl?.addEventListener('click', () => {
    isHtmlMode = !isHtmlMode;
    nextPlainCaret = null;
    dictationHtmlRange = null;
    if (isHtmlMode) {
      htmlEditorEl.textContent = plainTextareaEl.value;
    } else {
      plainTextareaEl.value = htmlEditorEl.innerText || htmlEditorEl.textContent || '';
    }
    syncEditorMode();
    markDirty();
  });

  /** Asking takes the selection out of the message, so it is put back before the link goes in. */
  async function addLink() {
    const selection = document.getSelection();
    const range = selection?.rangeCount && htmlEditorEl?.contains(selection.anchorNode) ? selection.getRangeAt(0).cloneRange() : null;
    const address = await askWebAddress({ title: 'Add link', confirmLabel: 'Add link' });
    if (!address || !isOpen) return;
    if (navigator.userActivation?.isActive) htmlEditorEl?.focus();
    if (range) {
      selection.removeAllRanges();
      selection.addRange(range);
    }
    if (range && !range.collapsed) {
      document.execCommand('createLink', false, address);
    } else {
      const link = document.createElement('a');
      link.href = address;
      link.textContent = address;
      document.execCommand('insertHTML', false, link.outerHTML);
    }
    markDirty();
  }

  formatBarEl?.addEventListener('click', (e) => {
    const btn = e.target.closest('button[data-cmd]');
    if (!btn) return;
    const cmd = btn.dataset.cmd;
    if (cmd === 'createLink') {
      void addLink();
      return;
    }
    document.execCommand(cmd, false, null);
    if (navigator.userActivation?.isActive) htmlEditorEl?.focus();
    markDirty();
  });

  function syncEditorMode() {
    formatBarEl?.classList.toggle('hidden', !isHtmlMode);
    htmlEditorEl?.classList.toggle('hidden', !isHtmlMode);
    plainTextareaEl?.classList.toggle('hidden', isHtmlMode);
    if (modeToggleBtnEl) modeToggleBtnEl.textContent = isHtmlMode ? 'Plain text' : 'Rich text';
  }

  /** The files of the mail this message passes on. */
  function takeFilesOf(message) {
    const parts = stagedParts;
    const asked = listReceivedFiles(callBackend, message).then((files) => {
      for (const file of files) {
        const part = { filename: file.filename, contentType: file.contentType, disposition: 'attachment', sizeBytes: file.sizeBytes, from: { messageId: message.id, attachmentId: file.id } };
        parts.push(part);
        bring(part);
      }
      if (parts !== stagedParts) return;
      listing = null;
      renderAttachments();
    });
    listing = asked;
    asked.catch(() => {});
  }

  function bring(part) {
    part.failed = null;
    part.arriving = fetchReceivedFile(callBackend, part.from.messageId, part.from.attachmentId)
      .then(({ stagedPartId }) => { part.stagedPartId = stagedPartId; }, (err) => { part.failed = err?.message || 'It could not be loaded.'; })
      .then(() => {
        part.arriving = null;
        if (!isOpen || !stagedParts.includes(part)) return;
        renderAttachments();
        if (activeDraftId || dirty) markDirty();
      });
  }

  const filesMissing = () => Boolean(listing) || stagedParts.some((part) => !part.stagedPartId);

  /** A message is sent or closed only with all its files, never quietly without one. */
  async function filesArrived() {
    const arriving = () => stagedParts.filter((part) => part.arriving);
    if (listing || arriving().length) showStatus('Loading files…');
    await listing;
    listing = null;
    while (arriving().length) await Promise.all(arriving().map((part) => part.arriving));
    const missing = stagedParts.find((part) => part.failed);
    if (missing) throw new Error(`${missing.filename} is not loaded. ${missing.failed} Try again or remove it.`);
  }

  function renderAttachments() {
    if (!attachmentsEl) return;
    attachmentsEl.replaceChildren(
      ...stagedParts.map((part) => {
        const chip = document.createElement('span');
        chip.className = 'att-chip';
        chip.textContent = `📎 ${part.filename} `;
        const sz = document.createElement('span');
        sz.className = 'att-size';
        sz.textContent = part.arriving ? 'Loading…' : part.failed ? 'Not loaded' : formatBytes(part.sizeBytes);
        const rm = document.createElement('button');
        rm.type = 'button';
        rm.className = 'btn-icon';
        rm.textContent = '×';
        rm.setAttribute('aria-label', `Remove ${part.filename}`);
        rm.addEventListener('click', () => {
          stagedParts.splice(stagedParts.indexOf(part), 1);
          renderAttachments();
          markDirty();
        });
        chip.append(sz);
        if (part.failed) {
          const again = document.createElement('button');
          again.type = 'button';
          again.className = 'btn-ghost';
          again.textContent = 'Try again';
          again.addEventListener('click', () => {
            bring(part);
            renderAttachments();
          });
          chip.append(again);
        }
        chip.append(rm);
        return chip;
      }),
    );
  }

  async function stageFiles(fileList) {
    for (const file of Array.from(fileList || [])) {
      showStatus(`Adding ${file.name}…`);
      try {
        const buf = new Uint8Array(await file.arrayBuffer());
        const res = await stageAttachmentChunks(callBackend, buf, {
          filename: file.name,
          contentType: file.type || 'application/octet-stream',
          disposition: 'attachment',
        });
        if (res?.part) {
          stagedParts.push({
            stagedPartId: res.part.stagedPartId || res.part.id,
            filename: res.part.filename,
            contentType: res.part.contentType,
            disposition: res.part.disposition,
            sizeBytes: res.part.sizeBytes,
          });
          renderAttachments();
          markDirty();
        }
        showStatus(`Added ${file.name}`);
      } catch (err) {
        showProblem(err?.message || `${file.name} was not added.`);
      }
    }
  }

  fileInputEl?.addEventListener('change', (e) => {
    void stageFiles(e.target.files);
    e.target.value = '';
  });

  dropzoneEl?.addEventListener('dragover', (e) => {
    e.preventDefault();
    dropzoneEl.classList.add('dragover');
  });
  dropzoneEl?.addEventListener('dragleave', () => dropzoneEl.classList.remove('dragover'));
  dropzoneEl?.addEventListener('drop', (e) => {
    e.preventDefault();
    dropzoneEl.classList.remove('dragover');
    void stageFiles(e.dataTransfer?.files);
  });

  /** `wanted`: the account and identity a message belongs to, and the addresses it was sent to. */
  function populateIdentities(state, wanted) {
    wantedSender = wanted;
    const accounts = state.accounts ?? [];
    availableIdentities = [];
    for (const acc of accounts) {
      const customIdentities = state.identitiesByAccount?.[acc.id];
      if (Array.isArray(customIdentities) && customIdentities.length > 0) {
        for (const id of customIdentities) {
          availableIdentities.push({ ...id, accountId: acc.id, accountEmail: acc.email });
        }
      } else {
        availableIdentities.push({
          id: `id-${acc.id}-default`,
          accountId: acc.id,
          name: acc.displayName || acc.email,
          email: acc.email,
          replyTo: '',
          signatureText: '',
          signaturePosition: 'below_quote',
        });
      }
    }
    const choices = availableIdentities.map((ident) => {
      const item = document.createElement('button');
      item.type = 'button';
      item.className = 'chariox-menu-item';
      item.setAttribute('role', 'menuitemradio');
      item.textContent = ident.name && ident.name !== ident.email
        ? `${ident.name} <${ident.email}>`
        : ident.email;
      return item;
    });
    identityMenuEl.replaceChildren(...choices);
    identityBtnEl.disabled = !choices.length;
    chooseSender(wanted);

    // Update autocomplete correspondents from cached messages
    if (correspondentDatalistEl) {
      const emails = new Set();
      for (const m of state.messages ?? []) {
        const f = normalizeSenderEmail(m.from);
        if (f) emails.add(f);
        for (const t of m.to ?? []) {
          const addr = normalizeSenderEmail(t);
          if (addr) emails.add(addr);
        }
      }
      correspondents = [...emails].sort();
      showSuggestions();
    }
  }

  function chooseSender({ accountId, identityId, addresses = [] }) {
    const ofAccount = availableIdentities.filter((identity) => !accountId || identity.accountId === accountId);
    const sender = ofAccount.find((identity) => identityId && identity.id === identityId)
      ?? ofAccount.find((identity) => addresses.includes(normalizeSenderEmail(identity.email)))
      ?? ofAccount[0]
      ?? availableIdentities[0];
    selectIdentity(identityMenuEl.children[availableIdentities.indexOf(sender)]);
  }

  function selectIdentity(item) {
    const choices = Array.from(identityMenuEl.children);
    selectedIdentity = availableIdentities[choices.indexOf(item)] ?? null;
    identityBtnEl.textContent = item?.textContent || 'No accounts';
    for (const choice of choices) {
      choice.classList.toggle('selected', choice === item);
      choice.setAttribute('aria-checked', String(choice === item));
    }
  }

  function buildDraftInput(preferences = {}, { omitDraftId = false, whileTyping = false } = {}) {
    const addresses = (field) => (whileTyping ? field.finished() : field.getValues());
    const ident = selectedIdentity;
    if (!ident) throw new Error('Add an account before composing.');
    const textBody = isHtmlMode
      ? (htmlEditorEl?.innerText || htmlEditorEl?.textContent || '')
      : (plainTextareaEl?.value || '');
    const htmlBody = isHtmlMode ? (htmlEditorEl?.innerHTML || '') : undefined;

    const payload = {
      ...(!omitDraftId && activeDraftId ? { draftId: activeDraftId } : {}),
      accountId: ident.accountId,
      identityId: ident.id,
      openCompose: false,
      resolveContacts: false,
      ...(ident.replyTo ? { replyTo: ident.replyTo } : {}),
      to: addresses(toField),
      cc: addresses(ccField),
      bcc: addresses(bccField),
      subject: subjectInputEl?.value || '',
      ...(replyContext.inReplyTo ? { inReplyTo: replyContext.inReplyTo } : {}),
      ...(replyContext.references?.length ? { references: replyContext.references } : {}),
      ...(replyContext.replyToMessageId ? { replyToMessageId: replyContext.replyToMessageId } : {}),
      ...(replyContext.replyAll ? { replyAll: true } : {}),
      ...(readReceiptEl?.checked ? { dispositionNotificationTo: ident.email } : {}),
      hideUserAgent: Boolean(preferences.hideUserAgent),
      hideTimezone: Boolean(preferences.hideTimezone),
      textBody,
      ...(htmlBody !== undefined ? { htmlBody } : {}),
      ...(stagedParts.length > 0
        ? {
            parts: stagedParts.filter((p) => p.stagedPartId).map((p) => ({
              stagedPartId: p.stagedPartId,
              filename: p.filename,
              contentType: p.contentType,
              disposition: p.disposition,
              ...(p.contentId ? { contentId: p.contentId } : {}),
            })),
          }
        : {}),
    };

    const encodedBytes = new TextEncoder().encode(JSON.stringify(payload)).length;
    if (encodedBytes > MAX_DRAFT_SNAPSHOT_BYTES) {
      throw new Error('The text is too long for one message. Attach it as a file instead.');
    }
    return payload;
  }

  // One save at a time: a second one waits for the first, or a new message would become two drafts.
  function saveDraft(options) {
    saving = saving.catch(() => {}).then(() => saveNow(options));
    return saving;
  }

  async function saveNow({ silent = false, asCopy = false, whileTyping = false } = {}) {
    clearTimeout(autosaveTimer);
    autosaveTimer = null;
    try {
      if (!silent) await filesArrived();
      const prefs = callbacks.getPreferences?.() ?? {};
      const input = buildDraftInput(prefs, { omitDraftId: asCopy, whileTyping });
      const saved = edits;
      const unfinished = whileTyping && [toField, ccField, bccField].some((field) => field.isTyping());
      const openThen = opened;
      if (!silent) showStatus('Saving draft…');
      const res = await callBackend('mail_draft', input);
      if (openThen !== opened) return res;
      activeDraftId = res.draftId;
      activeDraftVersion = res.draftVersion;
      // What was typed while this ran is saved by the timer that typing started. An address not finished yet, or a file
      // still on its way, is not in the draft: that is saved when the message closes.
      if (saved === edits) setDirty(unfinished || filesMissing());
      // A wrong address stays marked until it is corrected.
      if (problemEl) problemEl.textContent = '';
      showStatus('Draft saved');
      return res;
    } catch (err) {
      showProblem(silent ? `Not saved yet. ${err?.message || ''}`.trim() : err?.message || 'The draft was not saved.');
      throw err;
    }
  }

  async function sendMail() {
    try {
      if (toField.getValues().length === 0) {
        showProblem('Add at least one recipient.', toWrapEl);
        return;
      }
      const wrong = [toField, ccField, bccField].flatMap((field) => field.getValues()).find((address) => !isEmailAddress(address));
      if (wrong) {
        const field = [toField, ccField, bccField].find((one) => one.getValues().includes(wrong));
        showProblem(`${wrong} is not an email address.`, field === toField ? toWrapEl : field === ccField ? ccWrapEl : bccWrapEl);
        return;
      }
      let sendAfterMs = null;
      const rawSchedule = String(scheduleInputEl?.value || '').trim();
      if (rawSchedule) {
        const parsed = Date.parse(rawSchedule);
        if (!Number.isFinite(parsed) || parsed <= Date.now()) {
          showProblem('Choose a time in the future.', scheduleInputEl);
          return;
        }
        sendAfterMs = Math.floor(parsed);
      }
      await filesArrived();
      showStatus(sendAfterMs ? 'Scheduling…' : 'Sending…');
      const draft = await saveDraft({ silent: true });
      const sendPayload = sendAfterMs
        ? { ...draft.sendSnapshot, sendAfterMs }
        : draft.sendSnapshot;
      const res = await callBackend('mail_send', sendPayload);
      close();
      callbacks.onSent?.(res);
    } catch (err) {
      showProblem(err?.message || 'The message was not sent.');
    }
  }

  function hasRestorableDraftContent(draft) {
    if (!draft || typeof draft !== 'object') return false;
    return (
      'to' in draft ||
      'cc' in draft ||
      'bcc' in draft ||
      'subject' in draft ||
      'textBody' in draft ||
      'htmlBody' in draft
    );
  }

  function open(state, { mode = 'new', message = null, restoreDraft = null, title = null } = {}) {
    const received = mode === 'new' && !restoreDraft ? null : message;
    populateIdentities(state, {
      accountId: received?.accountId ?? (state.unifiedInbox ? null : state.selectedAccountId),
      addresses: [...(received?.to ?? []), ...(received?.cc ?? [])].map(normalizeSenderEmail),
      ...restoreDraft,
    });
    isOpen = true;
    opened += 1;
    setDirty(false);
    const restorable = hasRestorableDraftContent(restoreDraft);
    activeDraftId = restorable ? (restoreDraft?.draftId || null) : null;
    activeDraftVersion = restorable ? (restoreDraft?.draftVersion || 0) : 0;
    stagedParts = restorable && restoreDraft?.stagedParts ? [...restoreDraft.stagedParts] : [];
    listing = null;
    for (const part of stagedParts) if (!part.stagedPartId && part.from) bring(part);
    isHtmlMode = Boolean(restorable && restoreDraft?.isHtmlMode);
    replyContext = {
      inReplyTo: restorable ? (restoreDraft?.inReplyTo || null) : null,
      references: restorable && Array.isArray(restoreDraft?.references) ? [...restoreDraft.references] : [],
      replyToMessageId: null,
      replyAll: false,
    };

    if (restoreDraft) {
      if (titleEl) titleEl.textContent = title || 'Draft';
      toField.setValues(restoreDraft.to ?? []);
      ccField.setValues(restoreDraft.cc ?? []);
      bccField.setValues(restoreDraft.bcc ?? []);
      if (subjectInputEl) subjectInputEl.value = restoreDraft.subject || '';
      if (plainTextareaEl) plainTextareaEl.value = restoreDraft.textBody || '';
      if (htmlEditorEl) htmlEditorEl.innerHTML = restoreDraft.htmlBody || '';
    } else if (message && mode !== 'new') {
      const ident = selectedIdentity;
      const senderAddr = normalizeSenderEmail(message.from);
      if (mode === 'reply' || mode === 'reply_all') {
        if (titleEl) titleEl.textContent = mode === 'reply_all' ? 'Reply All' : 'Reply';
        toField.setValues(senderAddr ? [senderAddr] : []);
        if (mode === 'reply_all') {
          const selfEmail = normalizeSenderEmail(ident?.email);
          const ccList = [...(message.to ?? []), ...(message.cc ?? [])]
            .map((a) => normalizeSenderEmail(a))
            .filter((a) => a && a !== selfEmail && a !== senderAddr);
          ccField.setValues(ccList);
        } else {
          ccField.setValues([]);
        }
        bccField.setValues([]);
        const subj = message.subject || '';
        if (subjectInputEl) subjectInputEl.value = /^re:/i.test(subj) ? subj : `Re: ${subj}`;
        replyContext = {
          inReplyTo: message.messageId || null,
          references: [...(message.references ?? []), ...(message.messageId ? [message.messageId] : [])],
          replyToMessageId: message.id,
          replyAll: mode === 'reply_all',
        };
      } else if (mode === 'forward') {
        if (titleEl) titleEl.textContent = 'Forward';
        toField.setValues([]);
        ccField.setValues([]);
        bccField.setValues([]);
        const subj = message.subject || '';
        if (subjectInputEl) subjectInputEl.value = /^fwd?:/i.test(subj) ? subj : `Fwd: ${subj}`;
      } else if (mode === 'edit_as_new') {
        if (titleEl) titleEl.textContent = 'Edit as New';
        toField.setValues((message.to ?? []).map(normalizeSenderEmail));
        ccField.setValues((message.cc ?? []).map(normalizeSenderEmail));
        bccField.setValues([]);
        if (subjectInputEl) subjectInputEl.value = message.subject || '';
      }

      if (mode === 'forward' || mode === 'edit_as_new') takeFilesOf(message);
      const body = mode === 'edit_as_new'
        ? quotable(message.textBody || '')
        : composeBodyWithSignatureAndQuote({
            replyMode: mode === 'forward' ? 'forward' : 'reply',
            originalMessage: message,
            signatureText: ident?.signatureText || '',
            signaturePosition: ident?.signaturePosition || 'below_quote',
          });
      if (plainTextareaEl) plainTextareaEl.value = body;
      if (htmlEditorEl) htmlEditorEl.textContent = body;
    } else {
      const ident = selectedIdentity;
      if (titleEl) titleEl.textContent = 'New Message';
      toField.setValues([]);
      ccField.setValues([]);
      bccField.setValues([]);
      if (subjectInputEl) subjectInputEl.value = '';
      const body = composeBodyWithSignatureAndQuote({
        replyMode: 'new',
        signatureText: ident?.signatureText || '',
      });
      if (plainTextareaEl) plainTextareaEl.value = body;
      if (htmlEditorEl) htmlEditorEl.textContent = body;
    }

    if (readReceiptEl) readReceiptEl.checked = false;
    if (scheduleInputEl) scheduleInputEl.value = '';
    showProblem('');
    showStatus('');
    resetDictationState();
    if (!restoreDraft && plainTextareaEl?.value?.startsWith('\n')) {
      nextPlainCaret = 0;
    }
    syncEditorMode();
    renderAttachments();
    // While a message is open a notice has its own line above the buttons, so it covers no field.
    if (noticeEl) problemEl?.before(noticeEl);
    modalEl?.classList.remove('hidden');
    // A handoff or host navigation can open Compose without a user gesture.
    if (navigator.userActivation?.isActive) toInputEl?.focus();
  }

  function close() {
    identityMenu.close();
    clearTimeout(autosaveTimer);
    if (dictationPending || dictationPhase !== 'idle') void Promise.resolve(dictation?.cancel?.()).catch(() => {});
    resetDictationState();
    isOpen = false;
    opened += 1;
    setDirty(false);
    if (noticeEl) document.body.append(noticeEl);
    modalEl?.classList.add('hidden');
    callbacks.onClosed?.();
  }

  function hasUnsavedContent() {
    const subj = String(subjectInputEl?.value || '').trim();
    const body = isHtmlMode
      ? String(htmlEditorEl?.innerText || htmlEditorEl?.textContent || '').trim()
      : String(plainTextareaEl?.value || '').trim();
    return Boolean(
      dirty ||
        toField.getValues().length > 0 ||
        ccField.getValues().length > 0 ||
        bccField.getValues().length > 0 ||
        subj ||
        body ||
        stagedParts.length > 0,
    );
  }

  async function requestClose({ saveAsCopy = false } = {}) {
    if (!isOpen) return true;
    if (dirty && hasUnsavedContent()) {
      try {
        await saveDraft({ silent: false, asCopy: saveAsCopy });
      } catch (err) {
        showProblem(['The draft was not saved.', err?.message?.replace(/[^.!?]$/, '$&.'), 'Keep writing, or discard it.'].filter(Boolean).join(' '));
        return false;
      }
    }
    close();
    return true;
  }

  async function discardDraft() {
    // Something the person wrote can be brought back; an answer they never touched is just closed.
    const written = dirty || activeDraftId ? { ...snapshot(), draftId: null, draftVersion: 0 } : null;
    clearTimeout(autosaveTimer);
    autosaveTimer = null;
    await saving.catch(() => {});
    const draftIdToDelete = activeDraftId;
    if (draftIdToDelete) {
      try {
        await callBackend('mail_undo', { undoToken: `draft:${draftIdToDelete}` });
      } catch (err) {
        showProblem(err?.message || 'The draft was not deleted.');
        return false;
      }
    }
    activeDraftId = null;
    activeDraftVersion = 0;
    close();
    if (written) callbacks.onDraftDiscarded?.(written);
    return true;
  }

  saveDraftBtnEl?.addEventListener('click', () => {
    void saveDraft({ silent: false }).then(() => {
      callbacks.onDraftSaved?.();
    });
  });
  sendBtnEl?.addEventListener('click', () => void sendMail());
  discardBtnEl?.addEventListener('click', () => void discardDraft());
  closeBtnEl?.addEventListener('click', () => void requestClose());

  // Handoff snapshot for `chariox.view.beforeUpdate`
  async function flushBeforeUpdate() {
    if (!isOpen) return null;
    // Not saved is no loss here: the whole message is handed over.
    await saveUnsaved();
    return {
      entityId: activeDraftId || 'compose-unsaved',
      baseRevision: String(activeDraftVersion || 0),
      draft: JSON.stringify(snapshot()),
    };
  }

  /** The open message as it is, for `open({ restoreDraft })`. */
  function snapshot() {
    return {
      draftId: activeDraftId,
      draftVersion: activeDraftVersion,
      accountId: selectedIdentity?.accountId,
      identityId: selectedIdentity?.id,
      inReplyTo: replyContext.inReplyTo,
      references: replyContext.references,
      to: toField.getValues(),
      cc: ccField.getValues(),
      bcc: bccField.getValues(),
      subject: subjectInputEl?.value || '',
      isHtmlMode,
      textBody: plainTextareaEl?.value || '',
      htmlBody: htmlEditorEl?.innerHTML || '',
      stagedParts: stagedParts.map(({ arriving: _arriving, failed: _failed, ...part }) => part),
    };
  }

  // ---- Outbox Recovery Drawer ----
  function renderOutboxDrawer(outboxRows = []) {
    if (!outboxListEl) return;
    if (outboxRows.length === 0) {
      const empty = document.createElement('div');
      empty.className = 'list-empty';
      empty.textContent = 'Nothing is waiting to be sent.';
      outboxListEl.replaceChildren(empty);
      return;
    }

    outboxListEl.replaceChildren(
      ...outboxRows.map((row) => {
        const card = document.createElement('div');
        card.className = 'outbox-item';
        card.dataset.outboxId = row.id;

        const head = document.createElement('div');
        head.className = 'outbox-item-head';
        const subj = document.createElement('strong');
        subj.textContent = row.subject || '(no subject)';
        const badge = document.createElement('span');
        badge.className = `outbox-status-badge ${row.status}`;
        const { title, text } = describeSending(row);
        badge.textContent = title;
        head.append(subj, badge);

        const meta = document.createElement('div');
        meta.className = 'outbox-item-meta';
        meta.textContent = `To ${(row.to ?? []).join(', ')} · From ${row.from}`;
        const note = document.createElement('div');
        note.className = 'outbox-item-note';
        note.textContent = text;
        card.append(head, meta, note);

        // Only a message that reached some of its recipients has more to tell than the line above.
        if (row.status === 'partial_failure' || row.status === 'uncertain') {
          const list = document.createElement('div');
          list.className = 'recipient-status-list';
          for (const [address, outcome] of Object.entries(row.recipientOutcomes ?? {})) {
            const pill = document.createElement('span');
            pill.className = `rcpt-pill ${outcome.status}`;
            pill.textContent = `${outcome.status === 'accepted' ? '✓ ' : outcome.status === 'pending' ? '' : '✕ '}${address}`;
            list.append(pill);
          }
          card.append(list);
        }

        // Action buttons
        const actions = getOutboxActionsForRow(row);
        if (actions.length > 0) {
          const btnRow = document.createElement('div');
          btnRow.className = 'reader-toolbar-group';
          for (const act of actions) {
            const btn = document.createElement('button');
            btn.type = 'button';
            btn.className =
              act.variant === 'primary'
                ? 'btn-primary'
                : act.variant === 'danger'
                  ? 'btn-danger-ghost'
                  : 'btn-secondary';
            btn.textContent = act.label;
            btn.addEventListener('click', async () => {
              const input = buildOutboxReconcileInput(row.id, act.id, row.status);
              if (!input) return;
              btn.disabled = true;
              let done;
              try {
                done = await callBackend('mail_outbox_reconcile', input);
              } catch (err) {
                note.textContent = err?.message || 'That did not work.';
                btn.disabled = false;
                return;
              }
              if (act.id === 'edit' && done?.draftId) outboxModalEl?.classList.add('hidden');
              callbacks.onOutboxUpdated?.(done, { edit: act.id === 'edit' });
            });
            btnRow.append(btn);
          }
          card.append(btnRow);
        }

        return card;
      }),
    );
  }

  outboxFlushBtnEl?.addEventListener('click', async () => {
    await callBackend('mail_outbox_reconcile', {});
    callbacks.onOutboxUpdated?.();
  });
  outboxCloseBtnEl?.addEventListener('click', () => outboxModalEl?.classList.add('hidden'));

  return {
    open,
    close,
    closeIfDraft(draftId) {
      if (!isOpen) return false;
      if (draftId && activeDraftId !== draftId) return false;
      close();
      return true;
    },
    getActiveDraftId: () => activeDraftId,
    requestClose,
    discardDraft,
    /** Opens a discarded message again; it is saved again like something just typed. False when another one is open and cannot be saved. */
    async bringBack(state, written) {
      if (!(await requestClose())) return false;
      open(state, { restoreDraft: written });
      markDirty();
      return true;
    },
    saveUnsaved,
    saveDraft,
    sendMail,
    isOpen: () => isOpen,
    /** A message restored after an update of Mail is open before the accounts are known. */
    accountsLoaded(state) {
      if (isOpen && !selectedIdentity) populateIdentities(state, wantedSender);
    },
    flushBeforeUpdate,
    openOutbox(outboxRows) {
      renderOutboxDrawer(outboxRows);
      outboxModalEl?.classList.remove('hidden');
    },
    renderOutboxDrawer,
  };
}

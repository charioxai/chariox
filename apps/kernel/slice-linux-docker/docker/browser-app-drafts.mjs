// MP-08/MP-10/MP-11: browser-local editing state, never App calls or authority.
// Runs inside the verified App's own origin, beside its existing web storage.
export function installAppDrafts() {
  if (typeof document === 'undefined' || typeof location === 'undefined') return;
  const key = 'chariox.form-draft.v1:' + location.pathname;
  const eligible = field => field.form && (!field.disabled || field.hasAttribute?.('data-chariox-cutover-disabled')) && !field.readOnly
    && (field.id || field.name)
    && /^(?:INPUT|TEXTAREA|SELECT)$/.test(field.tagName)
    && (field.tagName !== 'INPUT' || /^(?:text|search|url|email|tel|number|date|datetime-local|time)$/.test(field.type))
    && !field.closest?.('[data-chariox-secret],[data-chariox-observation-protected],[data-observation-protected]')
    && !/off|password|one-time-code|cc-/i.test(field.getAttribute('autocomplete') ?? '')
    && !/off/i.test(field.form.getAttribute?.('autocomplete') ?? '')
    && !/password|passwd|passcode|token|secret|credential|authorization|(?:api|access|private|signing|auth)[_ -]?key|\botp\b|\bcvv\b|\bcvc\b/i.test(field.id + ' ' + field.name);
  const identity = field => JSON.stringify([field.form.id || field.form.name || '', field.tagName, field.id || field.name]);
  const MAX_FIELDS = 128;
  const allEligibleFields = () => [...document.querySelectorAll('input,textarea,select')].filter(eligible);
  const fields = () => allEligibleFields().slice(0, MAX_FIELDS);
  let saved = {}, loaded = false;
  const restored = new WeakSet(), edited = new WeakSet();
  // Retain field-level overflow failures across conditional unmounts until the
  // affected field is remounted and reconciled back within limits.
  const overflowedFields = new Map();
  const defaultValue = field => field.tagName === 'SELECT'
    ? ([...field.options].filter(option => option.defaultSelected).at(-1)
      ?? [...field.options].find(option => !option.disabled && !option.parentElement?.disabled))?.value ?? ''
    : field.defaultValue ?? '';
  const restore = () => {
    for (const field of fields()) {
      if (!loaded || restored.has(field) || edited.has(field)) continue;
      restored.add(field);
      const value = saved[identity(field)];
      if (Object.hasOwn(saved, identity(field)) && typeof value === 'string' && value.length <= 16384
        && field.value === defaultValue(field)) field.value = value;
    }
  };
  const captureDelta = () => {
    const mounted = allEligibleFields();
    const fieldCountOverflow = mounted.length > MAX_FIELDS;
    const set = {}, clear = [];
    for (const field of mounted) {
      const id = identity(field);
      // Emptied fields are kept: an empty value differs from a nonempty default.
      if (typeof field.value === 'string' && field.value !== defaultValue(field)) {
        if (field.value.length > 16384) {
          overflowedFields.set(id, 'field_limit_exceeded');
          continue;
        }
        overflowedFields.delete(id);
        set[id] = field.value;
      } else if (restored.has(field) || edited.has(field)) {
        overflowedFields.delete(id);
        clear.push(id);
      }
    }
    const overflowReason = fieldCountOverflow
      ? 'field_count_limit_exceeded'
      : (overflowedFields.size > 0 ? [...overflowedFields.values()][0] : null);
    return { overflow: Boolean(overflowReason), reason: overflowReason, set, clear };
  };
  const applyDeltas = (base, deltas) => {
    // Preserve unreconciled stored fields whose DOM nodes are currently unmounted
    // (for example, a loading or conditional UI state) instead of wiping them to {}.
    const next = { ...base };
    for (const delta of deltas) {
      if (delta.overflow) {
        return { overflow: true, reason: delta.reason, fields: null };
      }
      for (const id of delta.clear) delete next[id];
      for (const [id, value] of Object.entries(delta.set)) next[id] = value;
    }
    if (JSON.stringify(next).length > 65536) {
      return { overflow: true, reason: 'aggregate_limit_exceeded', fields: null };
    }
    return { overflow: false, reason: null, fields: next };
  };
  const snapshotDetailed = () => applyDeltas(saved, [captureDelta()]);
  const snapshot = () => {
    const result = snapshotDetailed();
    return result.overflow ? {} : result.fields;
  };
  // A failed open is not cached: the next edit reopens, so unavailable storage never freezes the App.
  let database;
  const open = () => database ??= new Promise((resolve, reject) => {
    const request = indexedDB.open('chariox-form-drafts', 1);
    request.onupgradeneeded = () => request.result.createObjectStore('drafts');
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(new Error('App draft storage unavailable'));
  }).catch(error => { database = undefined; throw error; });
  const commit = async value => {
    const db = await open();
    await new Promise((resolve, reject) => {
      // Strict completion includes flushing to disk, unlike localStorage or
      // IndexedDB's default relaxed transaction. Empty drafts are tombstones.
      const tx = db.transaction('drafts', 'readwrite', { durability: 'strict' });
      tx.oncomplete = resolve;
      tx.onabort = tx.onerror = () => reject(new Error('App draft commit failed'));
      tx.objectStore('drafts').put(value, key);
    });
  };
  const read = () => open().then(db => new Promise((resolve, reject) => {
    const request = db.transaction('drafts', 'readonly').objectStore('drafts').get(key);
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(new Error('App draft read failed'));
  })).then(value => {
    saved = value && typeof value === 'object' && !Array.isArray(value) ? value : {};
    loaded = true; restore();
  });
  let pending = read().catch(() => {});
  let latest = null, queued = 0, unsaved = false, notice;
  let pendingDeltas = [];
  const setUnsaved = value => {
    unsaved = value;
    if (value && !notice && document.body) {
      notice = document.createElement('div');
      notice.setAttribute('role', 'status');
      notice.setAttribute('data-chariox-draft-status', 'unsaved');
      notice.textContent = 'Draft not saved on this device. Retrying…';
      notice.style.cssText = 'position:fixed;bottom:8px;right:8px;z-index:2147483647;padding:6px 10px;background:#fff3cd;color:#332701;border-radius:4px;font:13px system-ui';
      document.body.append(notice);
    } else if (!value && notice) { notice.remove(); notice = undefined; }
  };
  const enqueue = draft => {
    ++queued;
    pending = pending.then(async () => {
      try {
        // A retained draft that could not be read is never replaced: read it again first.
        if (!loaded) await read();
        if (draft.delta.overflow) {
          // Never overwrite the last durable form draft with an empty tombstone on overflow.
          if (latest === draft) setUnsaved(true);
          return;
        }
        // Skip deltas already committed by an earlier batched worker so an older delta
        // can never overwrite a newer committed edit on disk.
        if (draft.queued?.committed) {
          if (latest === draft) { latest = null; setUnsaved(false); }
          return;
        }
        if (pendingDeltas.length === 0) {
          if (latest === draft) { latest = null; setUnsaved(false); }
          return;
        }
        const batchCount = pendingDeltas.length;
        const batch = pendingDeltas.slice(0, batchCount);
        const detail = applyDeltas(saved, batch);
        if (detail.overflow) {
          if (latest === draft) setUnsaved(true);
          return;
        }
        await commit(detail.fields);
        saved = detail.fields;
        for (const item of batch) item.committed = true;
        pendingDeltas.splice(0, batchCount);
        if (latest === draft) { latest = null; setUnsaved(false); }
      } catch { setUnsaved(true); }
      finally { --queued; }
    });
  };
  const save = () => {
    const delta = captureDelta();
    // Queue valid per-field deltas independently of overflow on another field so
    // an edit to a conditional field that later unmounts is never lost once overflow clears.
    let queuedDelta = null;
    if (Object.keys(delta.set).length > 0 || delta.clear.length > 0) {
      queuedDelta = { overflow: false, reason: null, set: delta.set, clear: delta.clear, committed: false };
      pendingDeltas.push(queuedDelta);
    }
    latest = { delta, queued: queuedDelta };
    enqueue(latest);
  };
  // Keep strict durability before normal publication. After a storage failure,
  // publish with an unsaved notice and retry the latest draft independently.
  const ready = document.readyState === 'loading'
    ? new Promise(resolve => document.addEventListener('DOMContentLoaded', resolve, {once:true})) : Promise.resolve();
  Object.defineProperty(globalThis, '__charioxAppDraftFlushed', { value: async () => {
    await ready;
    if (unsaved) { if (latest && !queued) enqueue(latest); }
    else await pending;
    restore(); return true;
  } });
  // Strict cutover capture: serializes with the existing form-write queue, merges
  // any unmounted event-time deltas in order, refuses overflow instead of writing
  // an empty tombstone over prior stored drafts, and propagates any IndexedDB failure
  // so navigation/reload holds closed instead of dropping edits.
  Object.defineProperty(globalThis, '__charioxAppDraftCaptureStrict', { value: async () => {
    await ready;
    const run = pending.catch(() => {}).then(async () => {
      if (!loaded) await read();
      else restore();
      const batch = [...pendingDeltas, captureDelta()];
      const result = applyDeltas(saved, batch);
      if (result.overflow) {
        throw Object.assign(
          new Error(`Form draft exceeds cutover capture limits (${result.reason}); prior stored draft preserved`),
          { code: 'form_draft_overflow' },
        );
      }
      await commit(result.fields);
      saved = result.fields;
      for (const item of pendingDeltas) item.committed = true;
      pendingDeltas = [];
      latest = null;
      setUnsaved(false);
      return { key, fields: result.fields, dirty: Object.keys(result.fields).length > 0 };
    });
    pending = run.catch(() => {});
    return await run;
  } });
  for (const event of ['input', 'change']) document.addEventListener(event, e => { if (eligible(e.target)) { edited.add(e.target); save(); } }, true);
  // reset fires before the browser applies default values, including App-driven resets.
  document.addEventListener('reset', e => {
    if (e?.target?.elements) {
      for (const f of e.target.elements) if (eligible(f)) edited.add(f);
    }
    queueMicrotask(save);
  }, true);
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', restore, {once:true});
  else restore();
  new MutationObserver(restore).observe(document, {childList:true, subtree:true});
}

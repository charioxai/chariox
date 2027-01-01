// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createDatePicker } from './date-picker.mjs';
import { formatInputDate, inputDatePlaceholder, instant, moment, parseInputDate, systemZone, wall } from './time.mjs';
const el = (id) => document.getElementById(id);
const dialog = el('editor');
const detail = el('detail');
const zones = new Set([systemZone, 'UTC', ...Intl.supportedValuesOf('timeZone')]);
for (const zone of zones) el('zone').add(new Option(zone.replaceAll('_', ' '), zone));
for (const option of el('reminder').options) el('second').add(option.cloneNode(true));
const datePlaceholder = inputDatePlaceholder();
for (const id of ['startDate', 'endDate', 'until']) {
  const field = el(id);
  if (field) field.placeholder = datePlaceholder;
}
const clockTimes = el('clock-times');
if (clockTimes) {
  for (let h = 0; h < 24; h++) {
    for (const m of ['00', '30']) {
      const opt = document.createElement('option');
      opt.value = String(h).padStart(2, '0') + ':' + m;
      clockTimes.append(opt);
    }
  }
}

let durationMs = 3600000;
function alertLabel(minutes) {
  if (minutes == null || minutes < 0) return '';
  if (minutes === 0) return 'At start';
  if (minutes === 60) return '1 hour before';
  if (minutes === 1440) return '1 day before';
  return minutes + ' minutes before';
}

function normalizeTime(value) {
  const trimmed = value.trim();
  const short = /^(\d):([0-5]\d)$/.exec(trimmed);
  return short ? '0' + short[1] + ':' + short[2] : trimmed;
}

function writeDateField(id, isoDate) {
  const input = el(id);
  const iso = parseInputDate(isoDate);
  input.dataset.iso = iso;
  input.value = iso ? formatInputDate(iso) : '';
  input.setCustomValidity('');
}

function readDateField(id, normalize = false) {
  const input = el(id);
  const raw = input.value.trim();
  if (!raw) {
    input.dataset.iso = '';
    input.setCustomValidity('');
    return '';
  }
  const iso = parseInputDate(raw);
  input.dataset.iso = iso;
  input.setCustomValidity(iso ? '' : 'Use ' + datePlaceholder);
  if (normalize && iso) {
    const formatted = formatInputDate(iso);
    if (input.value !== formatted) input.value = formatted;
  }
  return iso;
}

function writeWhen(name, raw) {
  const all = el('allDay').checked;
  const datePart = raw.slice(0, 10);
  const timePart = raw.length >= 16 ? raw.slice(11, 16) : name === 'start' ? '09:00' : '10:00';
  writeDateField(name + 'Date', datePart);
  if (!all) el(name + 'Time').value = timePart;
  el(name).value = all ? datePart : datePart ? datePart + 'T' + timePart : '';
}

function syncWhen(name, normalize = false) {
  const all = el('allDay').checked;
  const datePart = readDateField(name + 'Date', normalize);
  if (all) {
    el(name).value = datePart;
    return;
  }
  const timeInput = el(name + 'Time');
  const timePart = normalize ? normalizeTime(timeInput.value) : timeInput.value.trim();
  if (normalize && timePart !== timeInput.value) timeInput.value = timePart;
  el(name).value = datePart && /^([01]\d|2[0-3]):[0-5]\d$/.test(timePart) ? datePart + 'T' + timePart : '';
}

function dateInputs() {
  const all = el('allDay').checked;
  for (const name of ['start', 'end']) {
    const timeInput = el(name + 'Time');
    const currentDate = readDateField(name + 'Date') || el(name).value.slice(0, 10);
    const currentTime = timeInput.value || el(name).value.slice(11, 16) || (name === 'start' ? '09:00' : '10:00');
    timeInput.hidden = all;
    timeInput.required = !all;
    if (currentDate) {
      if (!all) timeInput.value = currentTime;
      el(name).value = all ? currentDate : currentDate + 'T' + currentTime;
    }
  }
  el('zone').parentElement.hidden = all;
  durationMs = all ? 86400000 : 3600000;
}
let activeCalendars = [];
function calendarSupportsOptions(calendarId) {
  if (!calendarId || calendarId === 'local') return true;
  return Boolean(activeCalendars.find((c) => c.id === calendarId)?.supportsOptions);
}
function options() {
  const unsupported = !calendarSupportsOptions(el('calendar').value);
  for (const name of ['travel', 'repeat', 'second', 'url']) {
    const input = el(name);
    (input.closest('label') || input).hidden = unsupported;
  }
  const untilHidden = unsupported || !el('repeat').value;
  el('untilRow').hidden = untilHidden;
  el('until').required = !untilHidden;
  el('until').disabled = untilHidden;
  if (untilHidden) {
    el('until').setCustomValidity('');
  } else {
    readDateField('until');
  }
}
el('allDay').onchange = dateInputs;
el('calendar').onchange = options;
el('repeat').onchange = options;

export function eventSheet(invoke, refresh) {
  const original = {};
  const DRAFT_FIELDS = [
    'title', 'location', 'notes', 'url', 'guests', 'repeat', 'until',
    'startDate', 'startTime', 'endDate', 'endTime', 'zone', 'calendar',
    'travel', 'free', 'reminder', 'second',
  ];
  let editing,
    opening = 0,
    initialSnapshot = '',
    pendingScope = null;
  const savingSessions = new Set();
  function draftSnapshot() {
    return JSON.stringify([el('allDay').checked, ...DRAFT_FIELDS.map((id) => el(id)?.value ?? '')]);
  }
  function resetSaveButtons(locked = Boolean(editing)) {
    el('save').disabled = false;
    el('save').textContent = locked ? 'Done' : 'Add';
    el('remove').disabled = false;
    dialog.removeAttribute('aria-busy');
  }
  function clearRepeatScope() {
    pendingScope = null;
    el('repeatScope').hidden = true;
    el('repeatScopeText').textContent = '';
  }
  function isLocalSeries(event) {
    if (!event || !(event.seriesId || event.repeat)) return false;
    const calendar = activeCalendars.find((c) => c.id === event.calendarId);
    return !calendar?.account;
  }
  function parseField(id) {
    const raw = el(id).value;
    if (!raw) return NaN;
    try {
      return el('allDay').checked ? Date.parse(raw) : instant(raw, el('zone').value, original[id]);
    } catch {
      return NaN;
    }
  }
  function formatField(ms) {
    return el('allDay').checked ? new Date(ms).toISOString().slice(0, 10) : wall(ms, el('zone').value);
  }
  function shiftEnd() {
    syncWhen('start');
    const startMs = parseField('start');
    if (!Number.isFinite(startMs) || durationMs <= 0) return;
    const nextEnd = startMs + durationMs;
    writeWhen('end', formatField(nextEnd));
    original.start = startMs;
    original.end = nextEnd;
  }
  function trackDuration() {
    syncWhen('end');
    const startMs = parseField('start');
    const endMs = parseField('end');
    if (Number.isFinite(startMs) && Number.isFinite(endMs) && endMs > startMs) {
      durationMs = endMs - startMs;
      original.end = endMs;
    }
  }
  const pickerEl = el('datePicker');
  const datePicker = pickerEl
    ? createDatePicker(pickerEl, {
        onSelect(fieldId, iso) {
          writeDateField(fieldId, iso);
          if (fieldId === 'startDate') {
            syncWhen('start', true);
            shiftEnd();
          } else if (fieldId === 'endDate') {
            syncWhen('end', true);
            trackDuration();
          } else if (fieldId === 'until') {
            readDateField('until', true);
          }
          clearRepeatScope();
        },
      })
    : null;
  for (const btn of document.querySelectorAll('[data-date-pick]')) {
    btn.addEventListener('click', () => datePicker?.open(btn.dataset.datePick, btn, { focusGrid: true }));
  }
  for (const id of ['startDate', 'endDate', 'until']) {
    el(id)?.addEventListener('keydown', (event) => {
      if (event.key !== 'ArrowDown' && event.key !== 'F4') return;
      event.preventDefault();
      const trigger = document.querySelector(`[data-date-pick="${id}"]`);
      datePicker?.open(id, trigger, { focusGrid: true });
    });
  }
  for (const id of ['repeat', 'calendar']) {
    el(id).addEventListener('change', () => {
      if (el('untilRow').hidden && datePicker?.activeField() === 'until') datePicker.close();
    });
  }
  el('startDate').addEventListener('change', () => {
    syncWhen('start', true);
    datePicker?.sync('startDate', el('startDate').dataset.iso);
    shiftEnd();
  });
  el('startDate').addEventListener('input', () => {
    shiftEnd();
    datePicker?.sync('startDate', el('startDate').dataset.iso);
  });
  el('startTime').addEventListener('input', shiftEnd);
  el('startTime').addEventListener('change', () => {
    syncWhen('start', true);
    shiftEnd();
  });
  el('endDate').addEventListener('change', () => {
    syncWhen('end', true);
    datePicker?.sync('endDate', el('endDate').dataset.iso);
    trackDuration();
  });
  el('endDate').addEventListener('input', () => {
    trackDuration();
    datePicker?.sync('endDate', el('endDate').dataset.iso);
  });
  el('endTime').addEventListener('input', trackDuration);
  el('endTime').addEventListener('change', () => {
    syncWhen('end', true);
    trackDuration();
  });
  el('until').addEventListener('input', () => {
    const iso = readDateField('until');
    datePicker?.sync('until', iso);
  });
  el('until').addEventListener('change', () => {
    const iso = readDateField('until', true);
    datePicker?.sync('until', iso);
  });
  const guestSuggestions = el('guest-suggestions');
  let guestSuggestTimer = null;
  let guestSuggestedFor = 0;
  function showGuestSuggestions(people = [], prefix = '') {
    if (!guestSuggestions) return;
    guestSuggestions.replaceChildren(
      ...people.slice(0, 20).map(({ name, address }) => {
        const opt = document.createElement('option');
        opt.value = prefix ? `${prefix}${address}` : address;
        if (name) opt.label = name;
        return opt;
      }),
    );
  }
  el('guests')?.addEventListener('input', (event) => {
    const raw = event.target.value;
    const comma = raw.lastIndexOf(',');
    const prefix = comma >= 0 ? raw.slice(0, comma + 1) + ' ' : '';
    const query = (comma >= 0 ? raw.slice(comma + 1) : raw).trim();
    const asked = ++guestSuggestedFor;
    clearTimeout(guestSuggestTimer);
    if (!query) {
      showGuestSuggestions();
      return;
    }
    guestSuggestTimer = setTimeout(async () => {
      const found = await Promise.resolve(invoke('people', { query })).catch(() => null);
      if (asked === guestSuggestedFor) showGuestSuggestions(found?.people ?? [], prefix);
    }, 150);
  });
  async function submit(action, fields = {}) {
    const active = document.querySelector('dialog[open]');
    if (!active) return;
    const session = opening;
    if (savingSessions.has(session)) return;
    savingSessions.add(session);
    const identity = editing ? { id: editing.id, revision: editing.revision } : {};
    const isEditor = active === dialog;
    const saveLabel = isEditor ? el('save').textContent : '';
    const removeLabel = isEditor ? el('remove').textContent : '';
    if (isEditor) {
      el('save').disabled = true;
      el('remove').disabled = true;
      if (action === 'delete') el('remove').textContent = 'Deleting…';
      else el('save').textContent = 'Saving…';
      dialog.setAttribute('aria-busy', 'true');
      dialog.querySelector('[role=alert]').textContent = '';
    }
    try {
      const meeting = fields.guests?.length || editing?.guests.length;
      const methods = {
        create: 'invite',
        edit: 'update_meeting',
        delete: 'cancel_meeting',
        respond: 'respond',
      };
      const result = await invoke(meeting ? methods[action] : action, { ...identity, ...fields });
      if (session === opening && active.open) active.close();
      await refresh(result);
    } catch (error) {
      if (session === opening && active.open) {
        active.querySelector('[role=alert]').textContent = error.message;
      }
    } finally {
      savingSessions.delete(session);
      if (isEditor && session === opening) {
        el('save').disabled = false;
        el('save').textContent = saveLabel;
        el('remove').disabled = false;
        el('remove').textContent = removeLabel;
        dialog.removeAttribute('aria-busy');
      }
    }
  }
  function editor(start, calendars, event, defaults) {
    opening += 1;
    editing = event;
    activeCalendars = calendars;
    const locked = Boolean(event);
    const allDay = Boolean(event?.allDay || (!event && defaults?.allDay));
    const zone = event?.timeZone || systemZone;
    el('zone').value = zone;
    el('allDay').checked = allDay;
    dateInputs();
    const defaultStartMs =
      allDay && !event ? Date.UTC(start.getFullYear(), start.getMonth(), start.getDate()) : +start;
    const defaultEndMs = defaultStartMs + (allDay ? 86400000 : 3600000);
    for (const [id, ms] of [
      ['start', event?.startMs ?? defaultStartMs],
      ['end', event?.endMs ?? defaultEndMs],
    ]) {
      original[id] = ms;
      writeWhen(id, allDay ? new Date(ms).toISOString().slice(0, 10) : wall(ms, zone));
    }
    durationMs = Math.max(allDay ? 86400000 : 60000, original.end - original.start);
    for (const field of ['title', 'location', 'notes', 'url', 'repeat'])
      el(field).value = event?.[field] ?? '';
    writeDateField('until', event?.until || '');
    el('travel').value = event?.travelMinutes ?? 0;
    el('free').value = event?.free ? 'free' : 'busy';
    el('guests').value = event?.guests.join(', ') ?? '';
    clearTimeout(guestSuggestTimer);
    guestSuggestedFor++;
    showGuestSuggestions();
    const choices = calendars.filter((c) => !c.readOnly);
    el('calendar').replaceChildren(
      ...choices.map((c) => new Option([c.account, c.name].filter(Boolean).join(' · '), c.id)),
    );
    el('calendar').value = event?.calendarId ?? choices[0]?.id;
    el('calendar').disabled = locked;
    const reminder = String(event?.reminderMinutes ?? 10);
    if (![...el('reminder').options].some((o) => o.value === reminder))
      el('reminder').add(new Option(reminder + ' minutes before', reminder));
    el('reminder').value = reminder;
    const second = String(event?.secondReminderMinutes ?? -1);
    if (![...el('second').options].some((o) => o.value === second))
      el('second').add(new Option(second + ' minutes before', second));
    el('second').value = second;
    resetSaveButtons(locked);
    el('remove').hidden = !locked;
    el('remove').textContent = 'Delete Event';
    datePicker?.close();
    clearRepeatScope();
    dialog.querySelector('[role=alert]').textContent = '';
    options();
    initialSnapshot = draftSnapshot();
    if (!dialog.open) dialog.showModal();
    dialog.scrollTop = 0;
    el('title').focus();
  }
  function show(event, calendars) {
    opening += 1;
    editing = event;
    const summary = el('summary');
    const calendar = calendars.find((c) => c.id === event.calendarId);
    summary.replaceChildren();
    const date = (ms) =>
      event.allDay ? new Date(ms).toISOString().slice(0, 10) : moment(ms);
    const laterSeries = Boolean(!event.readOnly && event.seriesId && event.seriesId !== event.id && calendar?.account);
    const alerts = [alertLabel(event.reminderMinutes), alertLabel(event.secondReminderMinutes)].filter(Boolean);
    for (const text of [
      event.title,
      event.location,
      date(event.startMs) + ' – ' + date(event.endMs - (event.allDay ? 86400000 : 0)),
      calendar?.name,
      event.travelMinutes > 0 && event.travelMinutes + ' min travel',
      alerts.length && 'Alert · ' + alerts.join(', '),
      event.free && 'Show as · Free',
      event.organizer && 'Organizer · ' + event.organizer,
      event.guests.join(', '),
      event.response,
      event.repeat,
      event.readOnly && 'Change this recurring event in its source calendar.',
      laterSeries && 'Edit the first event to change this series.',
      event.url,
      event.notes,
    ]) {
      if (!text) continue;
      const line = document.createElement(summary.children.length ? 'p' : 'h2');
      line.textContent = text;
      summary.append(line);
    }
    el('responses').hidden = !event.invited || event.readOnly || calendar?.readOnly;
    el('edit').hidden = event.invited || event.readOnly || laterSeries || calendar?.readOnly;
    el('edit').onclick = () => {
      detail.close();
      editor(null, calendars, event);
    };
    detail.querySelector('[role=alert]').textContent = '';
    detail.showModal();
  }
  // Native submission is blocked in the App sandbox. Keep HTML field validation.
  el('form').onkeydown = (event) => {
    if (
      event.key !== 'Enter' ||
      event.isComposing ||
      !event.target.matches('input:not([type]), input[type=email], input[type=url]')
    )
      return;
    event.preventDefault();
    el('save').click();
  };
  el('form').addEventListener('input', clearRepeatScope);
  dialog.addEventListener('cancel', (event) => {
    if (!datePicker?.activeField()) return;
    event.preventDefault();
    datePicker.close({ restoreFocus: true });
  });
  dialog.addEventListener('close', () => {
    opening += 1;
    resetSaveButtons(Boolean(editing));
    datePicker?.close();
    clearRepeatScope();
  });
  detail.addEventListener('close', () => {
    opening += 1;
  });
  el('save').onclick = () => {
    syncWhen('start', true);
    syncWhen('end', true);
    const untilIso = !el('untilRow').hidden ? readDateField('until', true) : '';
    if (!el('form').reportValidity()) return;
    const allDay = el('allDay').checked;
    const timeZone = el('zone').value;
    const read = (id) => (allDay ? Date.parse(el(id).value) : instant(el(id).value, timeZone, original[id]));
    const calendarId = el('calendar').value;
    try {
      const startMs = read('start');
      const endMs = Math.max(read('end'), allDay ? startMs + 86400000 : 0);
      const fields = {
        calendarId,
        title: el('title').value,
        location: el('location').value,
        notes: el('notes').value,
        startMs,
        endMs,
        timeZone,
        allDay,
        free: el('free').value === 'free',
        guests: el('guests')
          .value.split(',')
          .map((g) => g.trim())
          .filter(Boolean),
        reminderMinutes: Number(el('reminder').value),
        ...(calendarSupportsOptions(calendarId)
          ? {
              url: el('url').value,
              repeat: el('repeat').value,
              until: untilIso,
              travelMinutes: Number(el('travel').value),
              secondReminderMinutes: Number(el('second').value),
            }
          : {}),
      };
      if (editing && isLocalSeries(editing)) {
        pendingScope = { action: 'edit', fields };
        el('repeatScopeText').textContent = 'This is a repeating event.';
        el('scopeThis').textContent = 'Save for this event only';
        el('scopeFuture').textContent = 'Save for future events';
        el('repeatScope').hidden = false;
        el('scopeThis').focus();
        return;
      }
      submit(editing ? 'edit' : 'create', fields);
    } catch (error) {
      dialog.querySelector('[role=alert]').textContent = error.message;
    }
  };
  el('remove').onclick = () => {
    if (editing && isLocalSeries(editing)) {
      pendingScope = { action: 'delete', fields: {} };
      el('repeatScopeText').textContent = 'This is a repeating event.';
      el('scopeThis').textContent = 'Delete this event only';
      el('scopeFuture').textContent = 'Delete all future events';
      el('repeatScope').hidden = false;
      el('scopeThis').focus();
      return;
    }
    if (el('remove').textContent === 'Delete Event') el('remove').textContent = 'Confirm delete';
    else submit('delete');
  };
  for (const [id, scope] of [
    ['scopeThis', 'this'],
    ['scopeFuture', 'future'],
  ]) {
    el(id).onclick = () => {
      if (!pendingScope) return;
      const { action, fields } = pendingScope;
      clearRepeatScope();
      submit(action, { ...fields, scope });
    };
  }
  el('cancel').onclick = () => dialog.close();
  el('close').onclick = () => detail.close();
  for (const button of document.querySelectorAll('[data-response]'))
    button.onclick = () => submit('respond', { response: button.dataset.response });
  const hasUnsavedDraft = () => dialog.open && draftSnapshot() !== initialSnapshot;
  const isSaving = () => dialog.open && savingSessions.has(opening);
  return { editor, show, hasUnsavedDraft, isSaving };
}

const minutes = (date) => date.getHours() * 60 + date.getMinutes();

// The axis is local wall time, even on a day when clocks change.
export function positions(day, entries) {
  const tomorrow = new Date(day.getFullYear(), day.getMonth(), day.getDate() + 1);
  const items = entries
    .map((event) => {
      const start = event.startMs <= +day ? 0 : minutes(new Date(event.startMs));
      const end = event.endMs >= +tomorrow ? 1440 : minutes(new Date(event.endMs));
      return { event, start, end: Math.max(start + 1, end) };
    })
    .sort((a, b) => a.start - b.start);
  // Overlaps share a width until the last concurrent event finishes.
  let group = [],
    ends = [];
  function finish() {
    for (const item of group) item.columns = ends.length;
    group = [];
    ends = [];
  }
  for (const item of items) {
    if (ends.every((end) => end <= item.start)) finish();
    const available = ends.findIndex((end) => end <= item.start);
    item.column = available < 0 ? ends.length : available;
    ends[item.column] = Math.max(item.end, item.start + 25);
    group.push(item);
  }
  finish();
  return items;
}

export function timeline(grid, days, { element, dateLabel, eventRow, add }) {
  const allDay = element('div', '', 'all-day');
  const hours = element('div', '', 'hours');
  const axis = element('div', '', 'axis');
  const labels = Array.from({ length: 24 }, (_, h) => String(h).padStart(2, '0') + ':00');
  for (const label of labels) axis.append(element('div', label));
  hours.append(axis);
  allDay.append(element('small', 'All day'));
  for (const { date, entries } of days) {
    const banner = element('div', '');
    for (const entry of entries.filter((e) => e.allDay)) banner.append(eventRow(entry));
    allDay.append(banner);
    const slots = element('div', '', 'slots');
    const dayLabel = dateLabel(date);
    for (const [hour, label] of labels.entries()) {
      const slot = element('button', '', 'slot');
      slot.setAttribute('aria-label', 'New event · ' + dayLabel + ' · ' + label);
      slot.onclick = () => add(hour, date);
      slots.append(slot);
    }
    for (const { event, start, end, column, columns } of positions(
      date,
      entries.filter((e) => !e.allDay),
    )) {
      const row = eventRow(event);
      row.style.top = (start / 1440) * 100 + '%';
      row.style.height = ((end - start) / 1440) * 100 + '%';
      row.style.left = (column / columns) * 100 + '%';
      row.style.width = 100 / columns + '%';
      slots.append(row);
    }
    hours.append(slots);
  }
  if (allDay.querySelector('.event')) grid.append(allDay);
  grid.append(hours);
  return hours;
}

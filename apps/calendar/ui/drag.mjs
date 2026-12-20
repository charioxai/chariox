const minute = 60000;
const quarter = 15;
const holdMs = 400;
const slop = 8;
const edge = 40;

// Times land on the quarter-hour grid of the local wall clock.
export function snap(ms) {
  const date = new Date(ms);
  date.setSeconds(0, 0);
  date.setMinutes(Math.round(date.getMinutes() / quarter) * quarter);
  return +date;
}

// Moving across days keeps the wall-clock time, also over a clock change.
function shiftDays(ms, days) {
  const date = new Date(ms);
  date.setDate(date.getDate() + days);
  return +date;
}

export function dropTimes({ startMs, endMs }, { minutes, days, resize }) {
  if (resize)
    return {
      startMs,
      endMs: Math.max(startMs + quarter * minute, snap(endMs + minutes * minute)),
    };
  const start = snap(shiftDays(startMs, days) + minutes * minute);
  return { startMs: start, endMs: start + (endMs - startMs) };
}

// A refresh replaces the rows: one that arrives during a drag waits until the drop is saved, or the
// pointer would be left holding a row that is gone.
let held = 0;
let waiting = [];
export function settled() {
  return held ? new Promise((resolve) => waiting.push(resolve)) : Promise.resolve();
}
function release() {
  held -= 1;
  if (!held) for (const resolve of waiting.splice(0)) resolve();
}

// The day scrolls inside its grid on desktop and with the page on a phone.
function scroller(from) {
  for (let node = from; node; node = node.parentElement) {
    if (node.scrollHeight > node.clientHeight && /auto|scroll/.test(getComputedStyle(node).overflowY))
      return node;
  }
  return document.scrollingElement;
}

// A mouse drags at once; touch needs a long press first so a plain swipe still scrolls.
export function dragEvents(hours, { label, commit }) {
  const columns = () => [...hours.querySelectorAll(':scope > .slots')];
  const minuteHeight = (slots) =>
    slots.getBoundingClientRect().height / (Number(hours.style.getPropertyValue('--hour-count')) * 60);
  let endedAt = -Infinity;
  const swallow = (event) => {
    if (performance.now() - endedAt < 400) {
      event.stopPropagation();
      event.preventDefault();
    }
  };

  return function attach(row, event, dayIndex) {
    const handle = document.createElement('span');
    handle.className = 'resize';
    handle.setAttribute('aria-hidden', 'true');
    row.append(handle);
    row.classList.add('movable');
    const detail = row.querySelector('small');
    const text = detail?.textContent;
    let gesture = null;

    function update(e) {
      const { y, view, scroll, resize, slots, perMinute } = gesture;
      const top = view === document.scrollingElement ? 0 : view.getBoundingClientRect().top;
      const bottom = top + view.clientHeight;
      if (e.clientY < top + edge) view.scrollTop -= 8;
      else if (e.clientY > bottom - edge) view.scrollTop += 8;
      const minutes = Math.round((e.clientY - y + view.scrollTop - scroll) / perMinute);
      const all = columns();
      const target = resize
        ? dayIndex
        : Math.max(
            0,
            all.findLastIndex((column) => column.getBoundingClientRect().left <= e.clientX),
          );
      const days = target - dayIndex;
      gesture.times = dropTimes(event, { minutes, days, resize });
      if (resize) {
        row.style.height = gesture.height + ((gesture.times.endMs - event.endMs) / minute) * perMinute + 'px';
      } else {
        const dx = all[target].getBoundingClientRect().left - slots.getBoundingClientRect().left;
        const dy = ((gesture.times.startMs - shiftDays(event.startMs, days)) / minute) * perMinute;
        row.style.transform = 'translate(' + dx + 'px, ' + dy + 'px)';
      }
      if (detail) detail.textContent = label(gesture.times);
    }
    function arm() {
      gesture.armed = true;
      row.classList.add('dragging');
    }
    function reset() {
      row.classList.remove('dragging');
      row.style.transform = '';
      row.style.height = gesture?.styleHeight ?? row.style.height;
      if (detail) detail.textContent = text;
      if (gesture) {
        clearTimeout(gesture.timer);
        release();
      }
      gesture = null;
    }
    row.addEventListener('pointerdown', (e) => {
      if (gesture || (e.pointerType === 'mouse' && e.button !== 0)) return;
      const slots = row.closest('.slots');
      const view = scroller(hours);
      held += 1;
      gesture = {
        id: e.pointerId,
        touch: e.pointerType !== 'mouse',
        x: e.clientX,
        y: e.clientY,
        view,
        scroll: view.scrollTop,
        resize: e.target === handle,
        slots,
        perMinute: minuteHeight(slots),
        height: row.getBoundingClientRect().height,
        styleHeight: row.style.height,
        armed: false,
        times: null,
      };
      if (gesture.touch) gesture.timer = setTimeout(arm, holdMs);
      row.setPointerCapture?.(e.pointerId);
    });
    row.addEventListener('pointermove', (e) => {
      if (!gesture || e.pointerId !== gesture.id) return;
      const moved = Math.hypot(e.clientX - gesture.x, e.clientY - gesture.y);
      if (!gesture.armed) {
        if (gesture.touch) {
          if (moved > slop) reset();
          return;
        }
        if (moved < 4) return;
        arm();
      }
      update(e);
    });
    row.addEventListener('pointerup', (e) => {
      if (!gesture || e.pointerId !== gesture.id) return;
      const { armed, times } = gesture;
      if (armed) endedAt = performance.now();
      const changed = armed && times && (times.startMs !== event.startMs || times.endMs !== event.endMs);
      if (!changed) return reset();
      row.classList.remove('dragging');
      clearTimeout(gesture.timer);
      gesture = null;
      Promise.resolve(commit(event, times)).finally(release);
    });
    row.addEventListener('pointercancel', () => gesture && reset());
    row.addEventListener('lostpointercapture', () => gesture && reset());
    row.addEventListener('keydown', (e) => {
      if (e.key === 'Escape' && gesture) {
        e.stopPropagation();
        reset();
      }
    });
    // A held touch would otherwise scroll the day or open the context menu.
    row.addEventListener('touchmove', (e) => gesture?.armed && e.cancelable && e.preventDefault(), {
      passive: false,
    });
    row.addEventListener('contextmenu', (e) => gesture && e.preventDefault());
    // The release must not also open the event or swipe to the next period.
    row.addEventListener('click', swallow, true);
    row.addEventListener('touchend', swallow);
  };
}

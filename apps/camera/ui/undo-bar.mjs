// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
const SHOWN_FOR_MS = 6000;

/**
 * The bar that offers to bring the last deleted photo or video back. It shows for a moment after a deletion, by the
 * person or by an agent, and once when Camera opens. It goes by itself only while the person can see it (`isInView`) and
 * neither the pointer nor the keyboard is on it. After an Undo that failed it stays, so the person can try again.
 */
export function createUndoBar({
  bar,
  text,
  undo,
  dismiss,
  isInView,
  onUndo,
  setTimer = setTimeout,
  clearTimer = clearTimeout,
}) {
  let offered = null;
  let lastDeletedAt = 0;
  let stays = false;
  let timer = null;

  const hold = () => clearTimer(timer);
  const run = () => {
    hold();
    if (offered && !stays && isInView()) timer = setTimer(expire, SHOWN_FOR_MS);
  };
  const expire = () => {
    if (isInView()) hide();
  };
  const hide = () => {
    hold();
    offered = null;
    bar.hidden = true;
  };
  const show = (item, afterFailure) => {
    offered = item;
    stays = afterFailure;
    text.textContent = item.kind === 'video' ? 'Video deleted' : 'Photo deleted';
    bar.hidden = false;
    run();
  };

  for (const type of ['pointerenter', 'focusin']) bar.addEventListener(type, hold);
  for (const type of ['pointerleave', 'focusout']) bar.addEventListener(type, run);
  dismiss.addEventListener('click', hide);
  undo.addEventListener('click', async () => {
    const item = offered;
    hide();
    if (!(await onUndo(item)) && !offered) show(item, true);
  });

  return {
    /** Every camera state names what can still come back, newest deletion first. */
    follow(deleted) {
      const [latest] = deleted;
      if (latest && latest.deleted_at_ms > lastDeletedAt) {
        lastDeletedAt = latest.deleted_at_ms;
        show(latest, false);
      } else if (offered && !deleted.some((item) => item.path === offered.path)) {
        hide();
      }
    },
    /** The bar came into view: its time starts anew. */
    run,
  };
}

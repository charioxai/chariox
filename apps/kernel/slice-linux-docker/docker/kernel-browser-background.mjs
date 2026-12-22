// MP-08/MP-10/MP-11: focus emulation exposes visibility but does not keep a hidden
// RenderWidget scheduling frames. A tiny capture holds it awake. Its pixels are
// discarded here; the viewer and agent screenshots retain their protected paths.
export async function captureBackgroundRenderer(connection, targetId) {
  const { sessionId } = await connection.send('Target.attachToTarget', { targetId, flatten: true });
  let closed = false;
  let closing = null;
  let off = null;
  const detachListener = () => {
    const unsub = off;
    off = null;
    unsub?.();
  };
  off = connection.subscribe(message => {
    if (closed) return;
    if (message.method === 'Chariox.browserDisconnected'
      || (message.method === 'Target.detachedFromTarget' && message.params?.sessionId === sessionId)) {
      closed = true;
      detachListener();
      return;
    }
    if (message.method !== 'Page.screencastFrame' || message.sessionId !== sessionId) return;
    const frame = message.params?.sessionId;
    if (Number.isSafeInteger(frame)) void connection.send('Page.screencastFrameAck', { sessionId: frame }, sessionId).catch(() => {});
  });
  const close = () => {
    if (closing) return closing;
    if (closed) return Promise.resolve();
    closed = true;
    detachListener();
    closing = (async () => {
      try { await connection.send('Page.stopScreencast', {}, sessionId); }
      finally { await connection.send('Target.detachFromTarget', { sessionId }); }
    })();
    return closing;
  };
  try {
    await connection.send('Page.startScreencast', { format: 'jpeg', quality: 1, maxWidth: 16, maxHeight: 16, everyNthFrame: 1 }, sessionId);
    return close;
  } catch (error) {
    await close().catch(() => {});
    throw error;
  }
}

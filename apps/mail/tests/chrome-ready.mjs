const READY = /DevTools listening on (ws:\/\/\S+)\s/;

/**
 * The DevTools address Chrome prints once it is ready. How long that takes depends on the machine, so this waits for
 * the line itself or for the process to end; the limit only stops a Chrome that hangs.
 */
export function chromeDevToolsEndpoint(chrome, { limitMs = 120_000 } = {}) {
  return new Promise((resolve, reject) => {
    let stderr = '';
    const read = (chunk) => {
      stderr += chunk;
      const ready = stderr.match(READY);
      if (ready) settle(resolve, ready[1]);
    };
    const closed = (code, signal) => settle(reject, new Error(`Chrome ended before it was ready (${signal ?? code}): ${stderr}`));
    const failed = (error) => settle(reject, new Error(`Chrome did not start: ${error.message}`));
    const timer = setTimeout(() => settle(reject, new Error(`Chrome was not ready after ${limitMs} ms: ${stderr}`)), limitMs);
    function settle(done, value) {
      clearTimeout(timer);
      chrome.stderr.off('data', read);
      chrome.off('close', closed);
      chrome.off('error', failed);
      // Keep the pipe drained: Chrome goes on writing to it.
      chrome.stderr.resume();
      done(value);
    }
    chrome.stderr.setEncoding('utf8');
    chrome.stderr.on('data', read);
    chrome.once('close', closed);
    chrome.once('error', failed);
  });
}

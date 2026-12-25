// SPDX-License-Identifier: AGPL-3.0-only
// Only installed by the local UI server with CHARIOX_DEV_PHONE_TIMING=1.
// Never sample input values, key names, positions, selectors or page content.
if (window === window.top && matchMedia("(max-width: 700px)").matches) {
  const inputs = ["pointerdown", "pointerup", "keydown", "wheel"]
  const observers = []
  let sample
  let previousFrame
  let frame
  let until

  function collect(entries) {
    for (const entry of entries) {
      if (!sample || entry.startTime < sample.start_ms) continue
      if (entry.entryType === "layout-shift") sample.layout_shifts++
      if (entry.entryType === "longtask") sample.long_tasks++
      if (entry.entryType === "event" && inputs.includes(entry.name) && sample.events.length < 24) {
        sample.events.push({
          kind: entry.name,
          start_ms: Math.round(entry.startTime),
          duration_ms: Math.round(entry.duration),
        })
      }
    }
  }

  for (const type of ["event", "layout-shift", "longtask"]) {
    if (!PerformanceObserver.supportedEntryTypes.includes(type)) continue
    const observer = new PerformanceObserver(list => collect(list.getEntries()))
    observer.observe(type === "event" ? { type, durationThreshold: 16 } : { type })
    observers.push(observer)
  }

  function discard() {
    cancelAnimationFrame(frame)
    sample = undefined
    previousFrame = undefined
  }

  function tick(now) {
    if (previousFrame === undefined) sample.first_frame_ms = Math.round(now)
    else sample.frame_gaps_us.push(Math.round((now - previousFrame) * 1000))
    previousFrame = now
    if (now < until && sample.frame_gaps_us.length < 120) {
      frame = requestAnimationFrame(tick)
      return
    }
    for (const observer of observers) collect(observer.takeRecords())
    const body = JSON.stringify(sample)
    discard()
    fetch("/local-ui/v1/phone-timing", {
      method: "POST", mode: "same-origin", headers: { "Content-Type": "application/json" }, body,
    }).then(response => {
      if (!response.ok) console.warn("Phone timing report rejected", response.status)
    }).catch(() => console.warn("Phone timing report unavailable"))
  }

  function begin(event) {
    if (!event.isTrusted || document.hidden) return
    until = performance.now() + 600
    if (sample) return
    // Keep the frame window aligned with the compositor even when Chromium
    // omits fast events below its 16 ms reporting threshold.
    sample = {
      origin_ms: Math.round(performance.timeOrigin),
      start_ms: Math.floor(event.timeStamp),
      first_frame_ms: 0,
      frame_gaps_us: [],
      events: [],
      long_tasks: 0,
      layout_shifts: 0,
    }
    frame = requestAnimationFrame(tick)
  }

  for (const type of inputs) window.addEventListener(type, begin, { capture: true, passive: true })
  document.addEventListener("visibilitychange", discard)

  // Typed swipe outcome hook read only when this dev script is injected.
  globalThis.__charioxReportPhoneSwipe = swipe => {
    fetch("/local-ui/v1/phone-timing", {
      method: "POST",
      mode: "same-origin",
      keepalive: true,
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(swipe),
    }).then(response => {
      if (!response.ok) console.warn("Phone swipe report rejected", response.status)
    }).catch(() => console.warn("Phone swipe report unavailable"))
  }
}

// A rebuilt page starts every CSS animation over: a finished entrance would hide its content and play again on each tab
// switch, resize or recovery. The kernel's records say how far the page's own animations have run; the copies move there.
export const mirror2AnimationClock = 'chariox-animations'
type Clock = [name: string, time: number, pseudo?: string]

function readClocks(element: Element): Clock[] {
  try {
    const value: unknown = JSON.parse(element.getAttribute(mirror2AnimationClock) ?? '[]')
    return Array.isArray(value) ? value.filter((entry): entry is Clock => Array.isArray(entry) && typeof entry[0] === 'string' && Number.isFinite(entry[1])) : []
  } catch { return [] }
}

// `listed`: elements whose records list every animation they still have (the first build, in one packet or continued), so one
// they do not name has finished on the page.
// `elapsed`: ms since the clocks arrived. Returns how many elements had all their clocks applied.
export function syncMirror2Animations(roots: Iterable<DocumentOrShadowRoot>, listed: { has(element: Element): boolean }, elapsed: number): number {
  const copies = new Map<Element, CSSAnimation[]>()
  for (const root of roots) for (const animation of root.getAnimations()) {
    const target = (animation.effect as KeyframeEffect | null)?.target
    // A scroll-driven animation follows its scroller, never a clock.
    if (!target || !('animationName' in animation) || animation.timeline !== target.ownerDocument.timeline) continue
    const list = copies.get(target)
    if (!list) copies.set(target, [animation as CSSAnimation]); else if (!list.includes(animation as CSSAnimation)) list.push(animation as CSSAnimation)
  }
  let applied = 0
  for (const [element, animations] of copies) {
    const root = element.ownerDocument.documentElement, clocks = readClocks(element), had = clocks.length > 0
    for (const animation of animations) {
      const effect = animation.effect as KeyframeEffect
      const at = clocks.findIndex(([name, , pseudo]) => name === animation.animationName && (pseudo ?? null) === effect.pseudoElement)
      if (at >= 0) animation.currentTime = clocks.splice(at, 1)[0]![1] + (animation.playState === 'paused' ? 0 : elapsed)
      else if (listed.has(element) && root.hasAttribute(mirror2AnimationClock)) {
        const end = effect.getComputedTiming().endTime
        if (typeof end === 'number' && Number.isFinite(end)) animation.currentTime = end
      }
    }
    if (!had) continue
    if (clocks.length) { element.setAttribute(mirror2AnimationClock, JSON.stringify(clocks)); continue }
    applied++
    if (element === root) element.setAttribute(mirror2AnimationClock, '[]'); else element.removeAttribute(mirror2AnimationClock)
  }
  return applied
}

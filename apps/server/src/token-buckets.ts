/** Requests per key: `capacity` at once, then one more every `refillMs`. Full buckets go first when there are too many keys. */
export class TokenBuckets {
  private readonly buckets = new Map<string, {tokens: number; at: number}>()
  constructor(private readonly capacity: number, private readonly refillMs: number, private readonly maxKeys = 10_000) {}

  take(key: string, now = performance.now()): boolean {
    const bucket = this.buckets.get(key) ?? {tokens: this.capacity, at: now}
    bucket.tokens = this.refilled(bucket, now); bucket.at = now
    if (!this.buckets.has(key) && this.buckets.size >= this.maxKeys) this.makeRoom(now)
    this.buckets.set(key, bucket)
    if (bucket.tokens < 1) return false
    bucket.tokens--
    return true
  }

  clear(): void { this.buckets.clear() }

  private refilled(bucket: {tokens: number; at: number}, now: number): number {
    return Math.min(this.capacity, bucket.tokens + Math.max(0, now - bucket.at) / this.refillMs)
  }

  private makeRoom(now: number): void {
    for (const [key, bucket] of this.buckets) {
      if (this.refilled(bucket, now) >= this.capacity) this.buckets.delete(key)
      if (this.buckets.size < this.maxKeys) return
    }
    const oldest = this.buckets.keys().next().value
    if (oldest !== undefined) this.buckets.delete(oldest)
  }
}

/** Whose request it is: an IPv6 household has 2^64 addresses and counts as one. */
export function visitorNetwork(ip: string): string {
  if (!ip.includes(":") || /^::ffff:\d+\.\d+\.\d+\.\d+$/i.test(ip)) return ip.replace(/^::ffff:/i, "")
  const [head = "", tail] = ip.split("::")
  const left = head ? head.split(":") : [], right = tail ? tail.split(":") : []
  const groups = tail === undefined ? left : [...left, ...Array<string>(Math.max(0, 8 - left.length - right.length)).fill("0"), ...right]
  return groups.slice(0, 4).map(group => Number.parseInt(group, 16).toString(16)).join(":")
}

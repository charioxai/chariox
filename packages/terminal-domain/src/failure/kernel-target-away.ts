// SPDX-License-Identifier: AGPL-3.0-only
// Kernels this page has found away (the relay refused a connect, a socket closed with "target away"). The
// Cloud grant path reads it so that it asks the dashboard, which answers 200, before a request the Cloud
// would refuse with HTTP 400 while the kernel is not online.
const awayRefs = new Set<string>()

export function markKernelTargetAway(ref: string): void { awayRefs.add(ref) }

export function clearKernelTargetAway(ref: string): void { awayRefs.delete(ref) }

export function isKernelTargetAway(ref: string): boolean { return awayRefs.has(ref) }

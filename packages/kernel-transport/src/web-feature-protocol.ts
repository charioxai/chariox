// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// The combined layout and large-prompt carrier contract; older kernels retain
// fitted rendering and the smaller request budget. Other feature floors differ.
export const webFeatureMinimumProtocolVersion = 1024
// Row 487: a mirror v2 stream follows a page resize by an ordinary delta (`layout_delta`) instead of a layout reset.
export const browserLayoutDeltaProtocolVersion = 1015
// Row 2007: a changed list of children travels as the changed stretch (`child_splice`), not whole.
export const browserChildSpliceProtocolVersion = 1092

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const providerMarkStyles = `

.provider-mark-image {
  --provider-mark-url: none;
  display: inline-block;
  width: calc(var(--px) * 14);
  height: calc(var(--px) * 14);
  flex: 0 0 calc(var(--px) * 14);
  background: currentColor;
  -webkit-mask: var(--provider-mark-url) center / contain no-repeat;
  mask: var(--provider-mark-url) center / contain no-repeat;
}

`

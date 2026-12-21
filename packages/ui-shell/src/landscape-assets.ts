// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// SHA-256 prefixes of the full WebP and, for on-demand crops, its preview.
const crops = new Map<string, readonly [string, string?]>([
  ["catppuccin-latte-desktop", ["8151d15fc2d16854", "bda85a2f33a40a39"]],
  ["catppuccin-latte-phone", ["ce01d3bb4c603983", "cd0c9cc7b36eaca6"]],
  ["catppuccin-mocha-desktop", ["ca3341c4036bf8a5", "9a40dcbbdea73a1a"]],
  ["catppuccin-mocha-phone", ["f40a6859fe992053", "76a2ec667be804ae"]],
  ["dracula-desktop", ["2b5de4c7ee85fdf8", "a84c1238fdaa7f0e"]],
  ["dracula-phone", ["0214b5aa2bb5cc2f", "d8b84fcb7bf9092c"]],
  ["gruvbox-desktop", ["e1187c7eb60a6123", "9090cf96a17a649f"]],
  ["gruvbox-phone", ["37aa6fc30efcb84e", "8e3e1b891d60ed97"]],
  ["neutral-desktop", ["fc6c151df7003602", "da3a3aaca2e8ae45"]],
  ["neutral-phone", ["2cf734d7244e791e", "a4874f50f88d54d4"]],
  ["nord-desktop", ["72631f77df1f173d", "8182b149bcb45021"]],
  ["nord-phone", ["583edf66729d6312", "e3fe128c34cad0fe"]],
  ["opal-dark-desktop", ["54ee07513b7330c4", "ee5206262885c870"]],
  ["opal-dark-phone", ["b1861591d4670d80", "9bfeea909307c3c7"]],
  ["opal-light-desktop", ["01765d663546dca6", "918711de9575690f"]],
  ["opal-light-phone", ["4c45908f4c386f45", "8bda33419229d1b1"]],
  ["original-desktop", ["c62bb63af0fbfd9f"]],
  ["original-phone", ["d9147a2ed70439fd"]],
  ["tokyonight-desktop", ["e77fbd9d0df94308", "0a77b6f1ca80e2c3"]],
  ["tokyonight-phone", ["b9797b7efea84689", "e4a69970f6c3c335"]],
])

export function landscapeAssets(theme: string, phone: boolean) {
  const name = theme + (phone ? "-phone" : "-desktop")
  const hashes = crops.get(name)
  if (!hashes) return
  const [full, preview] = hashes
  return {
    full: name + "." + full + ".webp",
    preview: preview && name + "-preview." + preview + ".webp",
  }
}

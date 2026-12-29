# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only

"""Require both SPDX lines on changed source files that support comments."""

from fnmatch import fnmatchcase
from pathlib import Path
import re
import subprocess
import sys
import tomllib

rules = tomllib.loads(Path("REUSE.toml").read_text())["annotations"]


def licence(path):
    for rule in reversed(rules):
        paths = rule["path"]
        if isinstance(paths, str):
            paths = [paths]
        if any(fnmatchcase(path, pattern) for pattern in paths):
            return rule["SPDX-License-Identifier"]
    raise ValueError(f"No licence for {path}")


files = subprocess.check_output([
    "git", "diff", "--name-only", "--diff-filter=ACMRT", "-z", sys.argv[1] + "...HEAD",
]).decode().split("\0")
failed = False
for name in filter(None, files):
    path = Path(name)
    if path.is_symlink() or not path.is_file():
        continue
    if path.suffix not in {
        ".rs", ".js", ".cjs", ".mjs", ".ts", ".tsx", ".jsx", ".py", ".sh", ".c",
        ".cc", ".cpp", ".h", ".hpp", ".go", ".swift", ".css", ".html", ".wit",
        ".toml", ".yaml", ".yml", ".md", ".sql", ".proto",
    } and path.name != "Dockerfile":
        continue
    # Sent to a model word for word, so a comment there would be sent as well.
    if name == "apps/kernel/base/src/provider/assistant_runtime_instructions.md":
        continue
    if path.name == "pnpm-lock.yaml" or name.startswith(("patches/", "apps/kernel/vendor/")):
        continue
    with path.open(encoding="utf-8") as source:
        header = source.read(1024)
    expected = licence(name)
    match = re.search(r"SPDX-License-Identifier" r": ([^\r\n]+)", header)
    if (not match or match[1].removesuffix(" -->").removesuffix(" */").strip() != expected
            or not re.search(r"SPDX-FileCopyrightText: \S", header)):
        print(f"{name} needs a copyright header and the licence {expected}")
        failed = True
sys.exit(int(failed))

# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only

"""Check the author's DCO trailer on every commit introduced by a PR."""

import re
import subprocess
import sys


def git(*args):
    return subprocess.check_output(["git", *args], encoding="utf-8").rstrip("\n")


base, head = sys.argv[1:]
git("merge-base", base, head)
commits = git("rev-list", f"{base}..{head}").splitlines()
if not commits:
    sys.exit("No pull request commits found. Fetch the complete history.")

failed = False
for commit in commits:
    author, *signers = git(
        "show", "-s", "--format=%an <%ae>%n%(trailers:key=Signed-off-by,valueonly)", commit
    ).splitlines()
    if author not in signers or not re.fullmatch(r"[^<>]+ <[^<>\s@]+@[^<>\s@]+>", author):
        print(f"{commit[:12]} needs the author’s Signed-off-by trailer. See CONTRIBUTING.md.")
        failed = True
sys.exit(int(failed))

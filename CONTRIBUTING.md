<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: AGPL-3.0-only -->

# Contributing to Chariox

Read [AGENTS.md](AGENTS.md) for the build steps, architecture and test requirements.
Submit changes on a branch with a focused regression test.

## Sign off each commit

Read the [Developer Certificate of Origin 1.1](https://developercertificate.org/).
When you can make that certification, run `git commit -s` with your own name
and email configured in Git. Git adds a `Signed-off-by` trailer. It becomes
public with the commit. There is no contributor licence agreement (CLA).

The DCO check compares each commit's author with the sign-off trailers.
To fix your latest commit, run `git commit --amend --no-edit -s`. For earlier
commits, use interactive rebase to edit and sign your own commits individually.
Do not sign for another author.

## Mark new and edited files

Use the [licence for the directory](LICENSING.md). Put both lines near the top
using the file's comment syntax, after any interpreter directive.

```
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
```

For permissive directories use `MIT OR Apache-2.0` on the second line.
Preserve existing attribution. Use REUSE.toml for binary files, generated
lockfiles and formats without comments, such as JSON. Run `reuse lint` and
`python3 scripts/licensing/headers.py origin/main` before submitting.
When adding a dependency, run the [licence checks](.github/workflows/licences.yml)
and include its upstream notices where required.

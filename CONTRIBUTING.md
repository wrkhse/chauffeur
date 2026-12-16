# Contributing

## One-time local setup

Enable this repository's pre-commit hook once per checkout:

    git config core.hooksPath .githooks

On each commit the hook formats only staged files: rustfmt for .rs paths (edition 2024) and tidy v2.0.0 for the other staged files, using tidy's defaults (this repository has no tidy config). It re-stages the formatted result. tidy skips file types it does not recognize; a recognized file it cannot parse, a partially staged file, or a tidy download/checksum/platform failure stops the commit with a named reason. It does not run clippy, compile or tests. Both the downloaded and cached tidy archives are verified by SHA-256 before the binary is extracted and used; the binary is cached at ~/.cache/wrkhse/tidy-<sha>/, and the URL and pin live in .github/tidy.env.

## Review

A local review subagent reviews each pull request before it merges. It reads the PR
diff, follows the reviewer prompt in [docs/review-prompt.md](docs/review-prompt.md),
and returns a verdict of `MERGE AS IS` or `FIX FIRST` with its findings to the
maintainer who ran it. It posts nothing to CI or to the pull request, and no
required check depends on it.

Fork pull requests are reviewed the same way. The maintainer fetches the head with
`git fetch origin pull/<number>/head` and points the subagent at it.

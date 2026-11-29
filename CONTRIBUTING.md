# Contributing

## One-time local setup

Enable this repository's pre-commit hook once per checkout:

    git config core.hooksPath .githooks

On each commit the hook formats only staged files: rustfmt for .rs paths (edition 2024) and tidy v2.0.0 for the other staged files, using tidy's defaults (this repository has no tidy config). It re-stages the formatted result. tidy skips file types it does not recognize; a recognized file it cannot parse, a partially staged file, or a tidy download/checksum/platform failure stops the commit with a named reason. It does not run clippy, compile or tests. Both the downloaded and cached tidy archives are verified by SHA-256 before the binary is extracted and used; the binary is cached at ~/.cache/wrkhse/tidy-<sha>/, and the URL and pin live in .github/tidy.env.

## Manual review procedure for fork PRs

Fork pull requests cannot be reviewed in CI: the review job has no reviewer secrets for a fork, so the required `review` context fails by name with `review blocked: pull request from a fork; no secrets for the reviewer`. A fork PR must not be merged by bypassing that check.

To review one, an authorized maintainer mirrors the fork head into this repository and reviews the mirror:

1. Fetch the fork head into a branch here: `git fetch origin pull/<number>/head:fork-review-<number>` and `git push origin fork-review-<number>`.
2. Open a pull request from `fork-review-<number>` to `main`. The required checks, including the review bot, run there with secrets and post the verdict.
3. The maintainer follows that posted verdict. If it says `FIX FIRST`, fix the mirror branch and re-review; if it says `MERGE AS IS`, merge the mirror PR.
4. Close the original fork PR as superseded by the mirror PR. Record the mirror PR number in the fork PR so the review is auditable.

This path is a human decision tracked in wrkhse/workhorse#103; do not change the workflow's fork behaviour without an owner decision.

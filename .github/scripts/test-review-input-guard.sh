#!/usr/bin/env bash
set -euo pipefail

# Offline fixture for guard-review-inputs.sh. The gh stub records every call
# instead of reaching the network, so the fork case can prove that neither a
# secret nor a comment is used. The workflow half reads the shipped check.yml
# to prove the guard gate sits on every step that runs under always().
root=$(cd "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
guard="$root/.github/scripts/guard-review-inputs.sh"
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT

cat > "$tmp/gh" <<'STUB'
#!/usr/bin/env bash
printf '%s\n' "$*" >> "$GH_CALLS"
exit 0
STUB
chmod 755 "$tmp/gh"

all_green='{"rust":{"result":"success"},"package":{"result":"success"},"pre-commit":{"result":"success"}}'
precommit_red='{"rust":{"result":"success"},"package":{"result":"success"},"pre-commit":{"result":"failure"}}'

# GITHUB_OUTPUT and captured stdout share $tmp/out: the guard appends the
# allowed= line to the former and the ::error:: annotation to the latter.
invoke() {
  local head_repo="$1" needs="$2"
  : > "$tmp/out"
  rm -f -- "$tmp/gh.calls"
  GH_CALLS="$tmp/gh.calls" \
    REPO=owner/repo PR=7 HEAD_SHA=deadbeef \
    NEEDS="$needs" HEAD_REPO="$head_repo" \
    GITHUB_OUTPUT="$tmp/out" GH="$tmp/gh" \
    bash "$guard" >> "$tmp/out" 2>&1
}

has_line() {
  grep -Fxq -- "$2" "$1"
}

# 1. A head from a different repo is blocked by name before any gh call.
rc=0
invoke someone/chauffeur "$all_green" || rc=$?
if [ "$rc" -ne 1 ]; then
  printf 'FAIL: fork case exited %s, expected exactly 1\n' "$rc" >&2
  exit 1
fi
if ! has_line "$tmp/out" \
  '::error::review blocked: pull request from a fork; no secrets for the reviewer'; then
  printf 'FAIL: fork case did not emit the exact fork error line\n' >&2
  exit 1
fi
if ! has_line "$tmp/out" 'allowed=false'; then
  printf 'FAIL: fork case did not write allowed=false\n' >&2
  exit 1
fi
if [ -s "$tmp/gh.calls" ]; then
  printf 'FAIL: fork case called gh; no secret or comment may be used\n' >&2
  exit 1
fi
printf 'ok: fork blocked by name with no gh call\n'

# 2. Same repo and every need green: allow the reviewer, touch nothing else.
rc=0
invoke owner/repo "$all_green" || rc=$?
if [ "$rc" -ne 0 ]; then
  printf 'FAIL: green case exited %s, expected exactly 0\n' "$rc" >&2
  exit 1
fi
if grep -q '::error::' "$tmp/out"; then
  printf 'FAIL: green case emitted an error annotation\n' >&2
  exit 1
fi
if ! has_line "$tmp/out" 'allowed=true'; then
  printf 'FAIL: green case did not write allowed=true\n' >&2
  exit 1
fi
if [ -s "$tmp/gh.calls" ]; then
  printf 'FAIL: green case called gh\n' >&2
  exit 1
fi
printf 'ok: same-repo green exits 0\n'

# 3. A red need is named even though the gh stub returns no check-run legs.
rc=0
invoke owner/repo "$precommit_red" || rc=$?
if [ "$rc" -ne 1 ]; then
  printf 'FAIL: red-dependency case exited %s, expected exactly 1\n' "$rc" >&2
  exit 1
fi
if ! has_line "$tmp/out" '::error::review blocked: dependency pre-commit is red'; then
  printf 'FAIL: red dependency was not named exactly as dependency pre-commit is red\n' >&2
  exit 1
fi
if ! grep -qF 'pr comment' "$tmp/gh.calls"; then
  printf 'FAIL: red dependency did not post a gh pr comment\n' >&2
  exit 1
fi
printf 'ok: red dependency named and commented\n'

# The review job lives in exactly one workflow; discover it rather than
# naming a file. A missing or duplicated review job fails closed.
workflows=()
for candidate in "$root"/.github/workflows/*.yml; do
  [ -f "$candidate" ] || continue
  if grep -qE '^  review:' "$candidate"; then
    workflows+=("$candidate")
  fi
done
if [ "${#workflows[@]}" -ne 1 ]; then
  printf 'FAIL: expected exactly one workflow with a review job, found %s\n' \
    "${#workflows[@]}" >&2
  exit 1
fi
workflow="${workflows[0]}"

block="$tmp/review-block.yml"
awk '
  /^  review:/ { in_review = 1; print; next }
  in_review && /^  [a-z]/ { exit }
  in_review { print }
' "$workflow" > "$block"
if [ ! -s "$block" ]; then
  printf 'FAIL: could not extract the review job block\n' >&2
  exit 1
fi

gate="steps.guard.outputs.allowed == 'true'"

# Forks must reach the job so the guard can name the block; the job-level if:
# may no longer exclude them on head.repo.full_name.
job_if=$(awk '/^    if:/ { print; exit }' "$block")
if [ -z "$job_if" ]; then
  printf 'FAIL: review job has no if: line\n' >&2
  exit 1
fi
if ! printf '%s\n' "$job_if" | grep -qF 'always() &&'; then
  printf 'FAIL: review job if: lost always() &&\n' >&2
  exit 1
fi
if printf '%s\n' "$job_if" | grep -qF 'head.repo.full_name'; then
  printf 'FAIL: review job if: still excludes forks by head.repo.full_name\n' >&2
  exit 1
fi

# The guard runs on pinned scripts: the base-commit pin must precede it.
if ! awk '
  index($0, "- name: Pin review scripts to the base commit") { pinned = 1 }
  index($0, "- name: Require successful dependencies") && !pinned {
    early = 1; exit
  }
  END { exit early }
' "$block"; then
  printf 'FAIL: guard step appears before the trusted-script pin\n' >&2
  exit 1
fi
printf 'ok: trusted scripts pinned before guard\n'

# The guard step must carry id: guard: every gated step reads
# steps.guard.outputs.allowed, so a renamed id silently skips all gates.
guard_id_check() {
  local block=$1
  local found
  found=$(awk '
    index($0, "- name: Require successful dependencies") { in_guard = 1; next }
    in_guard && /^      - / { exit }
    in_guard && /^        id: guard$/ { found = 1 }
    END { print found ? "guard" : "" }
  ' "$block")
  if [ "$found" != guard ]; then
    printf 'FAIL: guard step is missing id: guard\n' >&2
    return 1
  fi
  printf 'ok: guard step has id: guard\n'
}

guard_id_check "$block" || exit 1

# Named negative: the same check must fail when the guard step loses its id.
no_id_block="$tmp/review-block-no-id.yml"
awk '
  index($0, "- name: Require successful dependencies") { in_guard = 1; print; next }
  in_guard && /^        id: guard$/ { next }
  in_guard && /^      - / { in_guard = 0 }
  { print }
' "$block" > "$no_id_block"
no_id_out="$tmp/no-id.out"
if guard_id_check "$no_id_block" > "$no_id_out" 2>&1; then
  printf 'FAIL: guard-id assertion passed on a block without id: guard\n' >&2
  exit 1
fi
if ! grep -Fxq 'FAIL: guard step is missing id: guard' "$no_id_out"; then
  printf 'FAIL: guard-id negative did not name the missing id\n' >&2
  exit 1
fi
printf 'ok: guard-id assertion fails by name when id: guard is removed\n'

# The guard itself must come from the base, never from the PR under review.
if ! grep -qF '            .github/scripts/guard-review-inputs.sh \' "$block"; then
  printf 'FAIL: guard script is not in the base-script pin allowlist\n' >&2
  exit 1
fi
printf 'ok: guard script restored from base allowlist\n'

gate_count=$({ grep -oF -- "$gate" "$block" || true; } | wc -l | tr -d '[:space:]')
if [ "$gate_count" -lt 4 ]; then
  printf 'FAIL: expected at least 4 guard gates in review job, found %s\n' \
    "$gate_count" >&2
  exit 1
fi

# Every step that runs under always() needs the gate on its own if: line.
for name in 'Review (fallback)' 'Post review' 'Enforce review verdict' \
  'Require a fresh posted review'; do
  if ! awk -v name="$name" -v needle="$gate" '
    index($0, "- name: " name) { start = NR; next }
    start && NR <= start + 4 && index($0, needle) { ok = 1; exit }
    start && NR > start + 4 { exit }
    END { exit !ok }
  ' "$block"; then
    printf 'FAIL: step %s has no guard gate within 4 lines\n' "$name" >&2
    exit 1
  fi
done

secret_count=$({ grep -oF 'secrets.OPENCODE_CLIENT_ID' "$block" || true; } \
  | wc -l | tr -d '[:space:]')
if [ "$secret_count" -ne 1 ]; then
  printf 'FAIL: expected exactly one secrets.OPENCODE_CLIENT_ID in review job, found %s\n' \
    "$secret_count" >&2
  exit 1
fi
printf 'ok: workflow gates every always() step\n'

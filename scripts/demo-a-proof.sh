#!/usr/bin/env bash
set -euo pipefail

# Demo A piece 1 joint proof: the real tack, barn and sourcefed-core binaries
# carry one triaged timer event through to its ack. CI-only. Every long-lived
# process starts in its own session; the single EXIT trap signals those
# sessions and removes the proof root, preserving the incoming exit status.

die() {
  printf 'demo-a-proof: %s\n' "$*" >&2
  exit 1
}

readonly REPO_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"

readonly TACK_REV=b4c167a6eb887865fa481014c17f9ec394398804
readonly SOURCEFED_REV=448a3f5fb7514dec921ad5edcad4cc1d7bf2d53a
# TACK_REV and SOURCEFED_REV are the other two pins; any bump of any pin goes
# through the guard PR.
barn_rev() {
  local values count lines
  lines=$(grep -cE '^(barn-luau|barn-luau-stall|barn-stall)[[:space:]]*=' "$REPO_ROOT/core/Cargo.toml" || true)
  if (( lines != 3 )); then die "barn crate lines missing in core/Cargo.toml"; fi
  values=$(grep -E '^(barn-luau|barn-luau-stall|barn-stall)[[:space:]]*=' "$REPO_ROOT/core/Cargo.toml" \
    | sed -n 's/.*rev = "\([^"]*\)".*/\1/p' | sort -u)
  count=$(printf '%s\n' "$values" | awk 'NF { n++ } END { print n + 0 }')
  if (( count != 1 )) || [[ -z "$values" ]]; then
    die "barn revs disagree in core/Cargo.toml: $(printf '%s ' "$values")"
  fi
  printf '%s' "$values"
}
readonly BARN_REV="$(barn_rev)"

cache_key() {
  local material=" tack $TACK_REV barn $BARN_REV sourcefed $SOURCEFED_REV" path content
  for path in \
    "tack/$TACK_REV/rust-toolchain.toml" \
    "tack/$TACK_REV/Cargo.lock" \
    "barn/$BARN_REV/rust-toolchain.toml" \
    "barn/$BARN_REV/Cargo.lock" \
    "sourcefed/$SOURCEFED_REV/rust/rust-toolchain.toml" \
    "sourcefed/$SOURCEFED_REV/rust/Cargo.lock" \
    "sourcefed/$SOURCEFED_REV/package-lock.json"; do
    content=$(curl -fsSL --max-time 30 --retry 3 --retry-all-errors --retry-delay 2 "https://raw.githubusercontent.com/wrkhse/$path") \
      || die "cache-key: could not fetch $path"
    if [[ -z "$content" ]]; then die "cache-key: empty fetch for $path"; fi
    material+=$'\n'"$path"$'\n'"$content"
  done
  printf 'demo-a1-%s\n' "$(printf '%s' "$material" | git hash-object --stdin)"
}

if [[ "${1:-}" == "--cache-key" ]]; then
  cache_key
  exit 0
fi

# Deadlines are seconds. Polls tick 0.1s, so none can outlive its deadline.
readonly CLONE_DEADLINE=240
readonly BUILD_DEADLINE=600
readonly DAEMON_READY_DEADLINE=30
readonly PROOF_DEADLINE=480
readonly ACK_LOG_DEADLINE=10
readonly TERM_GRACE=5
readonly KILL_GRACE=3
readonly TIMEOUT_KILL_AFTER=10
readonly ASSERT_DEADLINE=30

: "${RUNNER_TEMP:?RUNNER_TEMP is required}"
: "${GITHUB_STEP_SUMMARY:?GITHUB_STEP_SUMMARY is required}"

readonly PLUGIN_DIR="$REPO_ROOT/core/plugins/chauffeur-triage"
readonly HARNESS_SRC="$REPO_ROOT/scripts/demo-a-proof.mjs"

readonly PROOF_ROOT="$RUNNER_TEMP/demo-a1"
readonly CACHE_DIR="$RUNNER_TEMP/demo-a1-cache"
readonly PEER_DIR="$PROOF_ROOT/peers"
readonly TACK_DIR="$PEER_DIR/tack"
readonly BARN_DIR="$PEER_DIR/barn"
readonly SOURCEFED_DIR="$PEER_DIR/sourcefed"
readonly BIN_DIR="$PROOF_ROOT/runtime/bin"
readonly HOME_DIR="$PROOF_ROOT/home"
readonly TACK_STATE_DIR="$HOME_DIR/tack"
readonly TACK_SOCKET="$TACK_STATE_DIR/tack.sock"
readonly SOURCEFED_STATE_DIR="$PROOF_ROOT/sf-state"
readonly LOGS_DIR="$PROOF_ROOT/logs"
readonly DIST_DIR="$PROOF_ROOT/dist"
readonly CONSUMER_DIR="$CACHE_DIR/consumer"
readonly PACK_DIR="$CONSUMER_DIR/packs"
readonly DAEMON_LOG="$LOGS_DIR/daemon.log"
readonly RESULT_FILE="$PROOF_ROOT/result.json"
readonly CORE_WRAPPER="$BIN_DIR/sourcefed-core-wrapper"
readonly REAL_CORE_BIN="$BIN_DIR/sourcefed-core"
readonly STDIN_LOG="$LOGS_DIR/sourcefed-core.stdin.log"
readonly STDERR_LOG="$LOGS_DIR/sourcefed-core.stderr.log"

PGIDS=()
tack_pid=0
proof_pid=0
id=""
acked_id=""
shared_ids=""

export TACK_STATE_DIR
export SOURCEFED_STATE_DIR

record_group() {
  PGIDS+=("$1")
}

run_bounded() {
  local deadline="$1"
  shift
  timeout --kill-after="$TIMEOUT_KILL_AFTER"s "$deadline"s "$@"
}

groups_gone() {
  local pid
  for pid in "${PGIDS[@]}"; do
    if kill -0 -- "-$pid" 2>/dev/null; then return 1; fi
  done
  return 0
}

wait_groups() {
  local ticks="$1"
  while (( ticks > 0 )) && ! groups_gone; do
    sleep 0.1
    ticks=$((ticks - 1))
  done
}

cleanup() {
  local status=${1:-$?}
  trap - EXIT INT TERM

  local pid
  for pid in "${PGIDS[@]}"; do
    kill -TERM -- "-$pid" 2>/dev/null || true
  done
  wait_groups "$((TERM_GRACE * 10))"

  for pid in "${PGIDS[@]}"; do
    kill -KILL -- "-$pid" 2>/dev/null || true
  done
  wait_groups "$((KILL_GRACE * 10))"

  for pid in "${PGIDS[@]}"; do
    wait "$pid" 2>/dev/null || true
  done

  rm -rf -- "$PROOF_ROOT"
  exit "$status"
}
trap 'cleanup' EXIT
trap 'cleanup 130' INT
trap 'cleanup 143' TERM

make_layout() {
  rm -rf -- "$PROOF_ROOT"
  mkdir -p "$CACHE_DIR" "$TACK_DIR" "$BARN_DIR" "$SOURCEFED_DIR" "$BIN_DIR" "$TACK_STATE_DIR" "$SOURCEFED_STATE_DIR" "$LOGS_DIR" "$DIST_DIR" "$CONSUMER_DIR" "$PACK_DIR"
  chmod 0700 "$HOME_DIR"
  : > "$STDIN_LOG"
  : > "$STDERR_LOG"
  : > "$DAEMON_LOG"
}

clone_pinned() {
  local url="$1" rev="$2" dir="$3" head
  mkdir -p "$dir"
  run_bounded "$CLONE_DEADLINE" git -C "$dir" init -q
  run_bounded "$CLONE_DEADLINE" git -C "$dir" remote add origin "$url"
  run_bounded "$CLONE_DEADLINE" git -C "$dir" fetch --depth 1 origin "$rev"
  run_bounded "$CLONE_DEADLINE" git -C "$dir" checkout --detach FETCH_HEAD

  head=$(git -C "$dir" rev-parse HEAD)
  if [[ "$head" != "$rev" ]]; then
    die "$dir HEAD $head does not match pin $rev"
  fi
}

clone_peers() {
  clone_pinned https://github.com/wrkhse/tack "$TACK_REV" "$TACK_DIR"
  clone_pinned https://github.com/wrkhse/barn "$BARN_REV" "$BARN_DIR"
  clone_pinned https://github.com/wrkhse/sourcefed "$SOURCEFED_REV" "$SOURCEFED_DIR"
}

build_peer() {
  local name="$1" dir="$2" toolchain_file="$3"
  shift 3
  local channel
  channel=$(sed -n 's/^channel = "\(.*\)"$/\1/p' "$toolchain_file")
  if [[ -z "$channel" ]]; then die "no channel in $toolchain_file"; fi

  run_bounded "$BUILD_DEADLINE" rustup toolchain install "$channel" --profile minimal
  ( cd "$dir" && CARGO_TARGET_DIR="$CACHE_DIR/target-$name" run_bounded "$BUILD_DEADLINE" cargo "+$channel" build --locked "$@" )
  printf 'built %s at %s\n' "$name" "$(git -C "$dir" rev-parse HEAD)"
}

build_all() {
  build_peer tack "$TACK_DIR" "$TACK_DIR/rust-toolchain.toml" --workspace --bins
  build_peer barn "$BARN_DIR" "$BARN_DIR/rust-toolchain.toml" --workspace --bins
  build_peer sourcefed "$SOURCEFED_DIR" "$SOURCEFED_DIR/rust/rust-toolchain.toml" --release --manifest-path rust/Cargo.toml --bin sourcefed-core

  # barn resolves its helpers beside its own binary; there is no PATH fallback.
  install -m 0755 "$CACHE_DIR/target-tack/debug/tack" "$BIN_DIR/tack"
  install -m 0755 "$CACHE_DIR/target-tack/debug/tack-daemon" "$BIN_DIR/tack-daemon"
  install -m 0755 "$CACHE_DIR/target-tack/debug/tack-hook" "$BIN_DIR/tack-hook"
  install -m 0755 "$CACHE_DIR/target-barn/debug/barn" "$BIN_DIR/barn"
  install -m 0755 "$CACHE_DIR/target-barn/debug/barn-exec" "$BIN_DIR/barn-exec"
  install -m 0755 "$CACHE_DIR/target-barn/debug/barn-luau-stall" "$BIN_DIR/barn-luau-stall"
  install -m 0755 "$CACHE_DIR/target-sourcefed/release/sourcefed-core" "$REAL_CORE_BIN"
}

prepare_consumer() {
  local pkg name version stem tarball
  local deps='{"@modelcontextprotocol/client": "2.4.0"}'

  ( cd "$SOURCEFED_DIR" && npm_config_cache="$CACHE_DIR/npm-cache" run_bounded "$BUILD_DEADLINE" npm ci --no-audit --no-fund )
  ( cd "$SOURCEFED_DIR" && run_bounded "$BUILD_DEADLINE" npm run build:public )

  for pkg in packages/core packages/sdk packages/daemon packages/mcp packages/cli packages/sourcefed providers/jira providers/github providers/slack providers/yab providers/schedule providers/timer providers/core-follow; do
    name=$(run_bounded "$ASSERT_DEADLINE" jq -r '.name' "$SOURCEFED_DIR/$pkg/package.json")
    version=$(run_bounded "$ASSERT_DEADLINE" jq -r '.version' "$SOURCEFED_DIR/$pkg/package.json")
    stem=$(printf '%s' "$name" | sed 's/^@//; s#/#-#')
    tarball="$PACK_DIR/$stem-$version.tgz"

    ( cd "$SOURCEFED_DIR" && run_bounded "$BUILD_DEADLINE" npm pack "$SOURCEFED_DIR/$pkg" --pack-destination "$PACK_DIR" )
    deps=$(printf '%s' "$deps" | run_bounded "$ASSERT_DEADLINE" jq -c --arg name "$name" --arg file "file:$tarball" '. + {($name): $file}')
  done

  run_bounded "$ASSERT_DEADLINE" jq -n --argjson deps "$deps" '{name: "sourcefed-integration-consumer", version: "0.0.0", private: true, type: "module", dependencies: $deps}' > "$CONSUMER_DIR/package.json"

  ( cd "$CONSUMER_DIR" && npm_config_cache="$CACHE_DIR/npm-cache" run_bounded "$BUILD_DEADLINE" npm install --no-audit --no-fund )
  cp "$HARNESS_SRC" "$CONSUMER_DIR/demo-a-proof.mjs"
}

build_plugin() {
  if [[ ! -f "$PLUGIN_DIR/plugin.luau" ]]; then die "missing real plugin $PLUGIN_DIR/plugin.luau"; fi

  run_bounded "$BUILD_DEADLINE" "$BIN_DIR/tack" build "$PLUGIN_DIR" --out "$DIST_DIR"
  if ! run_bounded "$ASSERT_DEADLINE" jq -e --arg name chauffeur-triage '.name == $name' "$DIST_DIR/opencode/manifest.json" > /dev/null; then
    die "built manifest is not chauffeur-triage"
  fi
}

write_wrapper() {
  {
    printf '#!/usr/bin/env bash\n'
    printf 'set -uo pipefail\n'
    printf '\n'
    printf 'tee -a %q | %q "$@" 2> >(tee -a %q >&2)\n' "$STDIN_LOG" "$REAL_CORE_BIN" "$STDERR_LOG"
  } > "$CORE_WRAPPER"
  chmod 0755 "$CORE_WRAPPER"

  export SOURCEFED_CORE_FOLLOW_BIN="$CORE_WRAPPER"
}

wait_for_socket() {
  local ticks="$((DAEMON_READY_DEADLINE * 10))"
  while (( ticks > 0 )); do
    if [[ -S "$TACK_SOCKET" ]]; then return 0; fi
    if ! kill -0 "$tack_pid" 2>/dev/null; then die "tack-daemon exited before its socket appeared"; fi
    sleep 0.1
    ticks=$((ticks - 1))
  done
  die "tack-daemon socket did not appear within $DAEMON_READY_DEADLINE s"
}

start_daemon() {
  export HOME="$HOME_DIR"
  export TACK_BARN_BIN="$BIN_DIR/barn"
  export BARN_TEST_TRACE=1

  setsid "$BIN_DIR/tack-daemon" --socket "$TACK_SOCKET" --plugin "$PLUGIN_DIR" --plugin-name chauffeur-triage >> "$DAEMON_LOG" 2>&1 &
  tack_pid=$!
  record_group "$tack_pid"

  wait_for_socket
}

run_harness() {
  export DEMO_A1_HOME="$HOME_DIR"
  export DEMO_A1_TACK_SOCKET="$TACK_SOCKET"
  export DEMO_A1_SF_STATE="$SOURCEFED_STATE_DIR"
  export DEMO_A1_CORE_WRAPPER="$CORE_WRAPPER"
  export DEMO_A1_STDERR_LOG="$STDERR_LOG"
  export DEMO_A1_ACK_LOG_TIMEOUT_MS="$((ACK_LOG_DEADLINE * 1000))"
  export DEMO_A1_RESULT="$RESULT_FILE"
  export DEMO_A1_SOURCEFED_DIR="$SOURCEFED_DIR"
  export HOME="$HOME_DIR"

  cd "$CONSUMER_DIR"
  setsid timeout --kill-after="$TIMEOUT_KILL_AFTER"s "$PROOF_DEADLINE"s node demo-a-proof.mjs &
  proof_pid=$!
  record_group "$proof_pid"

  # set -e carries a harness failure out through the EXIT trap.
  wait "$proof_pid"
}

assert_result() {
  if [[ ! -f "$RESULT_FILE" ]]; then die "missing result file $RESULT_FILE"; fi

  id=$(run_bounded "$ASSERT_DEADLINE" jq -r '.id' "$RESULT_FILE")
  if ! run_bounded "$ASSERT_DEADLINE" jq -e '.eventKind == "timer.fired" and .annotations == {"chauffeurTriaged": "true", "chauffeurOutcome": "skip"} and .ackRPCs == 1 and ((.id | startswith("timer:demo:")) == true)' "$RESULT_FILE" > /dev/null; then
    die "result.json does not match the expected triage outcome"
  fi
}

assert_acks() {
  local ack_count stderr_count stderr_id stdin_lines stderr_lines ticks positions_file

  positions_file=$(run_bounded "$ASSERT_DEADLINE" jq -r '.stateDir + "/positions.json"' "$RESULT_FILE")

  # The ack RPC can return before the provider's child-stdin write lands in the logs.
  ticks=$((ACK_LOG_DEADLINE * 10))
  while (( ticks > 0 )); do
    stdin_lines=$(run_bounded "$ASSERT_DEADLINE" awk -v want="ack $id" '$0 == want { n++ } END { print n + 0 }' "$STDIN_LOG")
    stderr_lines=$(run_bounded "$ASSERT_DEADLINE" awk -v want="sourcefed-core: ack $id: 1 event(s) removed" '$0 == want { n++ } END { print n + 0 }' "$STDERR_LOG")
    if (( stdin_lines > 0 && stderr_lines > 0 )); then break; fi
    sleep 0.1
    ticks=$((ticks - 1))
  done
  if (( stdin_lines == 0 || stderr_lines == 0 )); then
    {
      printf 'demo-a-proof: ack logs did not settle within %s s\n' "$ACK_LOG_DEADLINE"
      printf -- '--- stdin tail ---\n'
      tail -n 20 "$STDIN_LOG" || true
      printf -- '--- stderr tail ---\n'
      tail -n 20 "$STDERR_LOG" || true
    } >&2
    die "expected one stdin ack and one stderr ack for $id after ${ACK_LOG_DEADLINE}s"
  fi

  ack_count=$(run_bounded "$ASSERT_DEADLINE" awk -v want="ack $id" '$0 == want { n++ } END { print n + 0 }' "$STDIN_LOG")
  stderr_count=$(run_bounded "$ASSERT_DEADLINE" awk -v want="sourcefed-core: ack $id: 1 event(s) removed" '$0 == want { n++ } END { print n + 0 }' "$STDERR_LOG")
  if [[ "$ack_count" != 1 || "$stderr_count" != 1 ]]; then
    die "expected one stdin ack and one stderr ack for $id, got $ack_count and $stderr_count"
  fi

  # The delivered id and the acked id are read independently of the expected one.
  acked_id=$(run_bounded "$ASSERT_DEADLINE" awk '/^ack / { print $2; exit }' "$STDIN_LOG")
  stderr_id=$(run_bounded "$ASSERT_DEADLINE" awk '/^sourcefed-core: ack / { v = $3; sub(/:$/, "", v); print v; exit }' "$STDERR_LOG")
  if [[ "$acked_id" != "$id" || "$stderr_id" != "$id" ]]; then
    die "delivered $id was acked as $acked_id and reported as $stderr_id"
  fi

  if [[ ! -f "$positions_file" ]]; then die "missing positions file $positions_file"; fi
  if ! run_bounded "$ASSERT_DEADLINE" jq -e --arg id "$id" '[ .pending[]? | .[1][]? | select(.id == $id) ] | length == 0' "$positions_file" > /dev/null; then
    die "acked id $id is still pending in $positions_file"
  fi
}

assert_trace() {
  local start_ids done_ids
  if [[ ! -f "$DAEMON_LOG" ]]; then die "missing daemon log $DAEMON_LOG"; fi
  if ! run_bounded "$ASSERT_DEADLINE" grep -Fq 'tack-daemon: hook eventBefore annotate' "$DAEMON_LOG"; then
    die "no eventBefore annotate hook line in the daemon log"
  fi

  start_ids=$(run_bounded "$ASSERT_DEADLINE" sed -n 's/.*host reply wait start: id=\([^[:space:]]*\).*/\1/p' "$DAEMON_LOG" | run_bounded "$ASSERT_DEADLINE" sort -u)
  done_ids=$(run_bounded "$ASSERT_DEADLINE" sed -n 's/.*host reply wait done: id=\([^[:space:]]*\) outcome=Line.*/\1/p' "$DAEMON_LOG" | run_bounded "$ASSERT_DEADLINE" sort -u)
  # comm compares whole lines, so a shared id is an exact start/done pair.
  shared_ids=$(run_bounded "$ASSERT_DEADLINE" comm -12 <(printf '%s\n' "$start_ids") <(printf '%s\n' "$done_ids"))
  if [[ -z "$shared_ids" ]]; then die "no matching barn wait start and done ids"; fi
}

write_summary() {
  {
    printf '### Demo A piece 1 joint proof\n\n'
    printf -- '- Event: `%s` (`%s`)\n' "$id" "$(run_bounded "$ASSERT_DEADLINE" jq -r '.eventKind' "$RESULT_FILE")"
    printf -- '- Annotations: `chauffeurTriaged="true"`, `chauffeurOutcome=skip`\n'
    printf -- '- Ack RPCs: 1, acked id `%s`\n' "$acked_id"
    printf -- '- Barn wait pair: `%s`\n' "$shared_ids"
    printf -- '- Pins: tack `%s`, barn `%s`, sourcefed `%s`\n' "$TACK_REV" "$BARN_REV" "$SOURCEFED_REV"
  } >> "$GITHUB_STEP_SUMMARY"
}

make_layout
clone_peers
build_all
prepare_consumer
build_plugin
write_wrapper
start_daemon
run_harness
assert_result
assert_acks
assert_trace
write_summary

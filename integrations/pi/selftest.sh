#!/bin/sh
# Prove the `olor gate` contract the Pi attachment depends on, without Pi.
#
# The extension is TypeScript and outside the Rust workspace, so its decision is
# proven here at the boundary it actually uses: the process exit code and the
# JSON. `make gate-check` runs this; it builds the binary first.
#
#   1. a repository with no state answers `can_stop: true`, exit 0, and the gate
#      creates nothing;
#   2. an eligible required stage answers `can_stop: false`, exit 10 — the only
#      outcome that makes the extension request a continuation;
#   3. deferring that stage with a deadline answers `can_stop: true`, exit 0 —
#      the extension stays quiet;
#   4. a live claim held by `pi-adapter` — the identity the extension passes —
#      answers `can_stop: false`, because settling it is the session's own work,
#      while the same claim held by another actor allows the stop.
#
# Usage: sh integrations/pi/selftest.sh   (OLOR_BIN=/path/to/olor overrides)
set -eu

root=$(cd "$(dirname "$0")/../.." && pwd)
bin=${OLOR_BIN:-$root/target/debug/olor}
if [ ! -x "$bin" ]; then
  echo "gate-selftest: FAIL no olor binary at $bin (run 'make build' or set OLOR_BIN)" >&2
  exit 1
fi

fail() {
  echo "gate-selftest: FAIL $*" >&2
  exit 1
}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT INT TERM

# One isolated state root and one throwaway repository; nothing else is touched.
HOME="$work/home"
XDG_STATE_HOME="$work/state"
OLOR_TELEMETRY=0
OLOR_SESSION=selftest
OLOR_HARNESS=pi
export HOME XDG_STATE_HOME OLOR_TELEMETRY OLOR_SESSION OLOR_HARNESS
mkdir -p "$HOME" "$XDG_STATE_HOME" "$work/repo"
git -C "$work/repo" init -q

db="$XDG_STATE_HOME/olorin/olorin.sqlite3"
olor() { "$bin" --db-path "$db" "$@"; }

# Echo "code<TAB>json" for one gate run; never leaves stderr behind.
gate() {
  set +e
  out=$("$bin" gate --db-path "$db" --path "$work/repo" "$@" 2>"$work/stderr")
  code=$?
  set -e
  [ -s "$work/stderr" ] && fail "gate wrote to stderr: $(cat "$work/stderr")"
  printf '%s\t%s' "$code" "$out"
}

expect() { # expect <label> <wanted-code> <wanted-can-stop> <extra-args...>
  label=$1
  wanted_code=$2
  wanted_stop=$3
  shift 3
  line=$(gate "$@")
  code=$(printf '%s' "$line" | cut -f1)
  json=$(printf '%s' "$line" | cut -f2)
  [ "$code" = "$wanted_code" ] || fail "$label: exit $code, wanted $wanted_code ($json)"
  case "$json" in
    *"\"can_stop\":$wanted_stop"*) ;;
    *) fail "$label: can_stop is not $wanted_stop ($json)" ;;
  esac
  printf 'ok - %s: exit %s, can_stop %s\n' "$label" "$code" "$wanted_stop"
}

first_id() { grep -o "$1_[0-9a-f-]\{36\}" | head -1; }

# 1. No state at all: the gate speaks for registered work only.
expect "unregistered repository allows a stop" 0 true
[ -e "$db" ] && fail "gate created $db"
[ -e "$(dirname "$db")" ] && fail "gate created $(dirname "$db")"
echo "ok - the gate created no state"

# 2. One eligible required stage: the extension would continue.
JSON=$(olor repo register --path "$work/repo" --idempotency-key selftest-register --actor selftest)
REPO=$(printf '%s' "$JSON" | first_id repo)
[ -n "$REPO" ] || fail "could not read the repository id from $JSON"
olor work create --title "gate selftest" --repository "$REPO" \
  --idempotency-key selftest-work --actor selftest >/dev/null
WORK=$(olor work list | first_id work)
[ -n "$WORK" ] || fail "could not read the work item id"
TASK_JSON=$(olor task create --work "$WORK" --title "prove the gate" --simple \
  --idempotency-key selftest-task --actor selftest)
TASK=$(printf '%s' "$TASK_JSON" | first_id task)
STAGE=$(printf '%s' "$TASK_JSON" | first_id stage)
[ -n "$TASK" ] && [ -n "$STAGE" ] || fail "could not read the task or stage id from $TASK_JSON"

expect "an eligible required stage refuses a stop" 10 false

# 3. The same stage deferred with a deadline: the extension stays quiet.
olor stage defer "$STAGE" --reason "selftest" --snooze-ms 3600000 \
  --expected-stage-version 1 --idempotency-key selftest-defer --actor selftest >/dev/null
expect "a deferred stage allows a stop" 0 true

# 4. A live claim: the extension's own identity refuses, a peer's does not.
CLAIM_JSON=$(olor task create --work "$WORK" --title "hold the claim" --simple --claim \
  --idempotency-key selftest-claim --actor pi-adapter)
CLAIM_STAGE=$(printf '%s' "$CLAIM_JSON" | first_id stage)
[ -n "$CLAIM_STAGE" ] || fail "could not claim a stage for the identity case from $CLAIM_JSON"
expect "the adapter's own live claim refuses a stop" 10 false --actor pi-adapter
expect "a live claim held elsewhere allows a stop" 0 true --actor someone-else

echo "gate-selftest: ok (5/5)"

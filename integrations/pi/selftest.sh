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
#      while the same claim held by another actor allows the stop;
#   5. the TypeScript extension (`decide`, `summarize`, `resolveGateActor`, and
#      the 3rd-settle continuation cap) is verified directly with `node`.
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
unset OLOR_ACTOR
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

# 5. Direct verification of the TypeScript extension (`decide`, `summarize`,
#    `resolveGateActor`, and the 3rd-settle continuation cap).
command -v node >/dev/null 2>&1 || fail "node is required to verify integrations/pi/olorin-gate/index.ts"
ext="$root/integrations/pi/olorin-gate/index.ts"
node_flag=""
if ! node -e 'import("node:url").then(({ pathToFileURL }) => import(pathToFileURL(process.argv[1]).href)).catch(() => process.exit(1))' "$ext" >/dev/null 2>&1; then
  if node --experimental-strip-types -e 'import("node:url").then(({ pathToFileURL }) => import(pathToFileURL(process.argv[1]).href)).catch(() => process.exit(1))' "$ext" >/dev/null 2>&1; then
    node_flag="--experimental-strip-types"
  else
    fail "node cannot import $ext (Node >= 22.6 with TypeScript strip-types required)"
  fi
fi

cat <<'EOF' > "$work/check-extension.mjs"
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";

const extUrl = pathToFileURL(process.argv[2]).href;
const mod = await import(extUrl);
const { decide, summarize, resolveGateActor, classifyGateRun } = mod;
const registerExtension = mod.default;

const wrapGate = (gate) => JSON.stringify({ ok: true, command: "gate", result: { gate } });

const runnableStage = {
  stage_id: "stg_runnable",
  task_id: "tsk_1",
  title: "write the parser",
  required: true,
  state: "eligible",
  assignee: null,
  holder: null,
  claim_age_ms: null,
};

const ownClaimStage = {
  stage_id: "stg_own_claim",
  task_id: "tsk_2",
  title: "finish own lease",
  required: true,
  state: "claimed",
  assignee: null,
  holder: "pi-adapter",
  claim_age_ms: 0,
};

const peerClaimStage = {
  stage_id: "stg_peer_claim",
  task_id: "tsk_3",
  title: "peer work",
  required: true,
  state: "claimed",
  assignee: null,
  holder: "someone-else",
  claim_age_ms: 120_000,
};

const unsettledBlockedStage = {
  stage_id: "stg_unsettled_ext",
  task_id: "tsk_4",
  title: "wait for external approval",
  required: true,
  state: "externally_blocked",
  assignee: null,
  holder: null,
  claim_age_ms: null,
};

const unsettledDeferredStage = {
  stage_id: "stg_unsettled_def",
  task_id: "tsk_5",
  title: "deferred without deadline",
  required: false,
  state: "deferred",
  assignee: null,
  holder: null,
  claim_age_ms: null,
};

// 1 & 2. decide() accepts exit 10 when runnable is empty and blocked holds own claim or unsettled stages.
const ownClaimGate = {
  can_stop: false,
  runnable: [],
  blocked: [ownClaimStage, peerClaimStage],
  reason: "you hold a live claim on 1 stage: renew, release or submit it",
};
assert.equal(decide({ code: 10, stdout: wrapGate(ownClaimGate) })?.blocked.length, 2);

const unsettledGate = {
  can_stop: false,
  runnable: [],
  blocked: [unsettledBlockedStage, unsettledDeferredStage],
  reason: "2 open stages with no deadline or unblock action; defer with --until or submit --outcome blocked --blocker-class external",
};
assert.equal(decide({ code: 10, stdout: wrapGate(unsettledGate) })?.blocked.length, 2);

// 3. decide() returns null on non-10 exits, killed, bad JSON, can_stop: true, or empty runnable+blocked.
const runnableGate = {
  can_stop: false,
  runnable: [runnableStage],
  blocked: [],
  reason: "1 runnable stage (1 required): work, defer or class it before stopping",
};
for (const code of [0, 2, 6]) {
  assert.equal(decide({ code, stdout: wrapGate(runnableGate) }), null);
}
assert.equal(decide({ code: 10, killed: true, stdout: wrapGate(runnableGate) }), null);
assert.equal(decide({ code: 10, stdout: "{not-json" }), null);
assert.equal(decide({ code: 10, stdout: wrapGate({ ...runnableGate, can_stop: true }) }), null);
assert.equal(decide({ code: 10, stdout: wrapGate({ can_stop: false, runnable: [], blocked: [], reason: "empty" }) }), null);

// 4. summarize() names runnable stages, own live claims, and unsettled stages.
const runnableSummary = summarize(runnableGate, "pi-adapter");
assert.match(runnableSummary, /stg_runnable/);
assert.match(runnableSummary, /write the parser/);

const ownSummary = summarize(ownClaimGate, "pi-adapter");
assert.match(ownSummary, /stg_own_claim/);
assert.match(ownSummary, /finish own lease/);
assert.match(ownSummary, /your live claim/);
assert.match(ownSummary, /held by pi-adapter for 0s/);
assert.doesNotMatch(ownSummary, /stg_peer_claim/);
assert.match(ownSummary, /stage renew/);
assert.match(ownSummary, /stage release/);
assert.match(ownSummary, /stage submit/);

const unsettledSummary = summarize(unsettledGate, "pi-adapter");
assert.match(unsettledSummary, /stg_unsettled_ext/);
assert.match(unsettledSummary, /wait for external approval/);
assert.match(unsettledSummary, /stg_unsettled_def/);
assert.match(unsettledSummary, /deferred without deadline/);
assert.match(unsettledSummary, /unsettled/);

// 5. resolveGateActor() trims and falls back to pi-adapter.
assert.equal(resolveGateActor({}), "pi-adapter");
assert.equal(resolveGateActor({ OLOR_ACTOR: undefined }), "pi-adapter");
assert.equal(resolveGateActor({ OLOR_ACTOR: "" }), "pi-adapter");
assert.equal(resolveGateActor({ OLOR_ACTOR: "   " }), "pi-adapter");
assert.equal(resolveGateActor({ OLOR_ACTOR: "custom" }), "custom");
assert.equal(resolveGateActor({ OLOR_ACTOR: "  custom  " }), "custom");

// 6. Extension handler lifecycle: 2 continuations, 3rd settle still runs gate + appends message + continue: false.
const handlers = new Map();
const execCalls = [];
let mockRun = { code: 10, stdout: wrapGate(runnableGate), killed: false };
const mockPi = {
  on(event, fn) {
    handlers.set(event, fn);
  },
  async exec(binary, args, options) {
    execCalls.push({ binary, args, options });
    return mockRun;
  },
};

registerExtension(mockPi);
const onInput = handlers.get("input");
const onBeforeSettle = handlers.get("agent_before_settle");
assert.equal(typeof onInput, "function");
assert.equal(typeof onBeforeSettle, "function");

const savedActor = process.env.OLOR_ACTOR;
try {
  delete process.env.OLOR_ACTOR;

  const s1 = await onBeforeSettle({ entries: [{ type: "assistant" }] }, { cwd: "/repo" });
  assert.equal(execCalls.length, 1);
  assert.deepEqual(execCalls[0].args, ["gate", "--path", "/repo", "--actor", "pi-adapter"]);
  assert.equal(s1?.continue, true);
  assert.equal(s1?.entries.length, 2);
  assert.equal(s1?.entries[1].type, "custom_message");
  assert.equal(s1?.entries[1].customType, "olorin-gate");
  assert.equal(s1?.entries[1].display, false);
  assert.match(s1?.entries[1].content, /stg_runnable/);

  const s2 = await onBeforeSettle({ entries: [] }, { cwd: "/repo" });
  assert.equal(execCalls.length, 2);
  assert.equal(s2?.continue, true);
  assert.equal(s2?.entries.length, 1);
  assert.equal(s2?.entries[0].type, "custom_message");

  // 3rd settle: STILL calls pi.exec, appends custom_message, and sets continue: false.
  process.env.OLOR_ACTOR = "custom-session";
  const s3 = await onBeforeSettle({ entries: [] }, { cwd: "/repo" });
  assert.equal(execCalls.length, 3);
  assert.deepEqual(execCalls[2].args, ["gate", "--path", "/repo", "--actor", "custom-session"]);
  assert.equal(s3?.continue, false);
  assert.equal(s3?.entries.length, 1);
  assert.equal(s3?.entries[0].type, "custom_message");
  assert.equal(s3?.entries[0].customType, "olorin-gate");

  // extension-sourced input does NOT reset the cap.
  onInput({ source: "extension" });
  const s4 = await onBeforeSettle({ entries: [] }, { cwd: "/repo" });
  assert.equal(execCalls.length, 4);
  assert.equal(s4?.continue, false);
  assert.equal(s4?.entries.length, 1);

  // interactive input DOES reset the cap.
  onInput({ source: "interactive" });
  const s5 = await onBeforeSettle({ entries: [] }, { cwd: "/repo" });
  assert.equal(execCalls.length, 5);
  assert.equal(s5?.continue, true);
  assert.equal(s5?.entries.length, 1);

  // quiet stop on exit 0 even after cap is reached.
  mockRun = { code: 0, stdout: wrapGate({ ...runnableGate, can_stop: true, runnable: [] }), killed: false };
  const s6 = await onBeforeSettle({ entries: [] }, { cwd: "/repo" });
  assert.equal(execCalls.length, 6);
  assert.equal(s6, undefined);

// 7. Exit 6: only the two schema codes are visible; the rest stay silent and
//    no exit-6 outcome consumes a continuation.
const wrapError = (code, message = "schema mismatch") =>
  JSON.stringify({ schema_version: 1, ok: false, command: "gate", error: { code, message, details: {}, next_actions: [] } });

assert.deepEqual(classifyGateRun({ code: 10, stdout: wrapGate(runnableGate) }), {
  kind: "gate",
  gate: runnableGate,
});
assert.equal(classifyGateRun({ code: 6, stdout: wrapError("migration_required") })?.kind, "schema");
assert.match(classifyGateRun({ code: 6, stdout: wrapError("migration_required") })?.content ?? "", /`olor migrate`/);
assert.equal(classifyGateRun({ code: 6, stdout: wrapError("schema_too_new") })?.kind, "schema");
assert.match(classifyGateRun({ code: 6, stdout: wrapError("schema_too_new") })?.content ?? "", /Upgrade the `olor` binary/);

// Silent: killed/timeout, malformed JSON, missing code, storage/other codes,
// missing binary, and any non-10/6 exit.
assert.equal(classifyGateRun({ code: 6, stdout: wrapError("migration_required"), killed: true }), null);
assert.equal(classifyGateRun({ code: 6, stdout: "{not-json" }), null);
assert.equal(classifyGateRun({ code: 6, stdout: "{}" }), null);
assert.equal(classifyGateRun({ code: 6, stdout: wrapError("storage") }), null);
assert.equal(classifyGateRun({ code: 6, stdout: wrapError("something_else") }), null);
assert.equal(classifyGateRun({ code: null, stdout: "" }), null);
assert.equal(classifyGateRun({ code: 0, stdout: wrapGate({ ...runnableGate, can_stop: true, runnable: [] }) }), null);
assert.equal(classifyGateRun({ code: 2, stdout: wrapError("migration_required") }), null);

// A fresh extension: one exit-10 continuation, then an exit-6 envelope (no
// counter increment, visible, continue:false), then another exit-10 still
// continues because the cap was not consumed.
const schemaHandlers = new Map();
const schemaCalls = [];
let schemaRun = { code: 10, stdout: wrapGate(runnableGate), killed: false };
const schemaPi = {
  on(event, fn) {
    schemaHandlers.set(event, fn);
  },
  async exec(binary, args, options) {
    schemaCalls.push({ binary, args, options });
    return schemaRun;
  },
};
registerExtension(schemaPi);
const schemaBeforeSettle = schemaHandlers.get("agent_before_settle");

const schemaS1 = await schemaBeforeSettle({ entries: [] }, { cwd: "/repo" });
assert.equal(schemaS1?.continue, true);

schemaRun = { code: 6, stdout: wrapError("migration_required"), killed: false };
const schemaVisible = await schemaBeforeSettle({ entries: [] }, { cwd: "/repo" });
assert.equal(schemaVisible?.continue, false);
assert.equal(schemaVisible?.entries.length, 1);
assert.equal(schemaVisible?.entries[0].type, "custom_message");
assert.equal(schemaVisible?.entries[0].customType, "olorin-gate");
assert.equal(schemaVisible?.entries[0].display, true);
assert.match(schemaVisible?.entries[0].content, /`olor migrate`/);

schemaRun = { code: 6, stdout: wrapError("schema_too_new"), killed: false };
const upgradeVisible = await schemaBeforeSettle({ entries: [] }, { cwd: "/repo" });
assert.equal(upgradeVisible?.continue, false);
assert.equal(upgradeVisible?.entries[0].display, true);
assert.match(upgradeVisible?.entries[0].content, /Upgrade the `olor` binary/);

// Silent exit-6 cases: fail open with no entries and no continuation change.
for (const silent of [
  { code: 6, stdout: "{not-json", killed: false },
  { code: 6, stdout: wrapError("storage"), killed: false },
  { code: 6, stdout: wrapError("migration_required"), killed: true },
  { code: null, stdout: "", killed: false },
]) {
  schemaRun = silent;
  const result = await schemaBeforeSettle({ entries: [{ type: "assistant" }] }, { cwd: "/repo" });
  assert.equal(result, undefined);
}

// The two exit-6 messages did not increment the continuation counter: this
// third exit-10 in this fresh extension is only the second continuation.
schemaRun = { code: 10, stdout: wrapGate(runnableGate), killed: false };
const schemaS3 = await schemaBeforeSettle({ entries: [] }, { cwd: "/repo" });
assert.equal(schemaS3?.continue, true);
schemaRun = { code: 10, stdout: wrapGate(runnableGate), killed: false };
const schemaS4 = await schemaBeforeSettle({ entries: [] }, { cwd: "/repo" });
assert.equal(schemaS4?.continue, false);
assert.equal(schemaCalls.length, 9);
} finally {
  if (savedActor === undefined) delete process.env.OLOR_ACTOR;
  else process.env.OLOR_ACTOR = savedActor;
}
EOF

if [ -n "$node_flag" ]; then
  node "$node_flag" "$work/check-extension.mjs" "$ext" || fail "pi extension node verification failed"
else
  node "$work/check-extension.mjs" "$ext" || fail "pi extension node verification failed"
fi
echo "ok - pi extension decide, summarize, resolveGateActor, and 3rd-settle cap"
echo "gate-selftest: ok (5/5 cli, 8/8 extension)"

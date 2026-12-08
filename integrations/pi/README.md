# Pi attachment: `olorin-gate`

A Pi 1.7 extension that attaches the `olor gate` decision to the last point
where Pi will listen: `agent_before_settle`. When the ledger says stopping is
not allowed (a runnable stage, your live claim, or an unsettled
blocked/deferred stage remains), the turn does not settle quietly — Pi asks
the model to resolve or settle it, with those stages named.

`olor` stays harness-agnostic; this file and the binary are the whole contract.

## Install

Symlink the extension directory where Pi discovers it (`*/index.ts`, one level
deep). Global, all projects:

```sh
ln -s /path/to/olorin/integrations/pi/olorin-gate ~/.pi/agent/extensions/olorin-gate
```

Project-local, travels with the repository and loads once the project is
trusted:

```sh
mkdir -p .pi/extensions
ln -s ../../integrations/pi/olorin-gate .pi/extensions/olorin-gate   # from repo root
```

Reload with `/reload`, or restart Pi. Requirements: `olor` on `PATH`, and the
repository registered (`olor repo register --path . ...`) with state in the
default database under your OS state directory (e.g.
`$XDG_STATE_HOME/olorin/olorin.sqlite3` on Linux/Unix).

## What it does

On every `agent_before_settle`:

1. runs `olor gate --path <ctx.cwd> --actor <identity>` (`pi-adapter` by default) with a 1500 ms timeout;
2. on exit **10** with `result.gate.can_stop: false`, appends a
   `custom_message` (`customType: "olorin-gate"`, not shown in the TUI) that
   names each holding stage — `runnable` stages, live `claimed` stages held by
   your resolved actor (`your live claim`), and unsettled `deferred` or
   `externally_blocked` stages lacking a deadline or unblock action — with id,
   title, state, `required`, `assignee` (when set), holder, and claim age, plus
   the verbs that make stopping legal;
3. sets `continue: true` for up to **2** forced continuations per operator
   instruction; on the 3rd settle attempt it still runs `olor gate` and
   appends the `custom_message` summary, returning `continue: false`;
4. on exit **6** with `error.code: "migration_required"` or `"schema_too_new"`,
   appends a **visible** `custom_message` (`display: true`) naming the one
   remediation — ``run `olor migrate` `` for the first, upgrade the binary for
   the second — and returns `continue: false` without consuming a continuation.
   Those two schema codes are the only exit-6 payloads ever shown.

At most **2** forced continuations per operator instruction. The counter resets
on the next user input (`input` from `interactive` or `rpc`, never from an
extension), so a single instruction cannot spin in a loop, and the operator's
next message gets the same allowance. Every continuation is a normal response
turn: the model can work the stage, defer it, block it, accept it, or explain
why it cannot.

## It fails open

The extension never breaks a session. All of these are silent: `olor` missing
from `PATH`, a timeout or killed process, exit 0 or 10 without a usable gate
payload, exit 2 for usage, exit 6 with a malformed envelope, a missing
`error.code`, `storage`, or any other schema code, invalid JSON, a repository
that is not registered, and any exception inside the handler. No message, no
continuation, nothing on stderr. Only `migration_required` and `schema_too_new`
on exit 6 are visible, and neither increments the continuation counter.

Exit 0 from `olor gate` is the ordinary quiet path: every open stage is
deferred with a deadline, externally blocked with an unblock action, or
accepted, or nothing is tracked in this repository.

## Verify without Pi

`integrations/pi/selftest.sh` proves the only contract the extension relies on —
the exit code and the JSON — against a synthetic state in a temporary directory:

```sh
make gate-check          # builds the binary, then runs the fixture
# or: OLOR_BIN=/path/to/olor sh integrations/pi/selftest.sh
```

It asserts all five CLI cases (exit 0 with no state and nothing created, exit 10
on an eligible required stage, exit 0 once deferred with a deadline, exit 10 for
`pi-adapter`'s own live claim, and exit 0 when held by another actor) plus
direct verification of `decide()`, `classifyGateRun()`, `summarize()`,
`resolveGateActor()`, both visible exit-6 envelopes, the silent exit-6 cases,
the no-counter-increment assertion, and the 3rd-settle cap in
`olorin-gate/index.ts`.

## Why the cap exists

`continue: true` is evaluated again after the next response, so an unconditional
one loops forever. Two attempts is enough for a model that intends to work the
stage; a third would only burn tokens. When the cap is reached the turn settles
with the decision visible in telemetry (`gate` exits 10, then `agent_settled`),
which is exactly the failure mode the extension exists to make measurable.

## Acting identity

The extension passes `--actor pi-adapter`, or `OLOR_ACTOR` when that is set in
the environment that launched Pi. The identity is what lets the gate
distinguish two situations that look identical from the outside:

- **you** still hold a live claim — the turn is refused, because settling it is
  yours to do;
- **a peer** holds it — the stage is reported under `blocked` and the turn may
  end, since nothing you can run would change it. Recovering that claim is a
  peer or owner action once the lease expires.

For the first rule to fire, writes made in the same session have to carry the
same name: when `OLOR_ACTOR` is unset, write with `--actor pi-adapter`. A live
claim under any other actor is reported and never refuses.

When running concurrent Pi sessions in the same repository, export a distinct
`OLOR_ACTOR` value in each session so two sessions do not share the
`pi-adapter` claim identity. Otherwise the gate treats another session's live
claim as yours and refuses settlement for both sessions.

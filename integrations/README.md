# Olorin agent integrations

Harness-agnostic glue for giving an agent durable execution state through the
`olor` CLI. Nothing here depends on a specific agent framework: one Markdown
snippet for the always-on context, one Agent Skill for the detail, and a
reference sheet for exact flags.

```text
integrations/
├── AGENTS.md                              # paste-ready snippet (~200 words)
├── pi/
│   ├── README.md                          # what the attachment does and why
│   ├── selftest.sh                        # proves the exit-code contract, no Pi
│   └── olorin-gate/index.ts               # Pi 1.7 extension on agent_before_settle
└── skills/olorin/
    ├── SKILL.md                           # role playbooks, error recovery
    └── references/commands.md             # all 51 leaf subcommands, exact flags
```

`skills/olorin/` is self-contained: copy that one directory anywhere and it
still works — no relative link escapes it.

## 1. Always-on context (the snippet)

`integrations/AGENTS.md` is written to be pasted verbatim, unedited. It tells
an agent three things: orient with the read-only `status`, escalate to the
skill when the work is multi-stage, and the two commands that close a solo
task.

| harness | paste into |
|---|---|
| Claude Code | `CLAUDE.md` (project root or `~/.claude/CLAUDE.md`) |
| pi / opencode / Codex / Gemini CLI | `AGENTS.md` (project root or `~/.pi/agent/AGENTS.md`, `~/.agents/AGENTS.md`) |
| anything else | whichever file the harness injects into the system prompt |

Append it as its own section so the file stays idempotent:

```sh
cat /path/to/olorin/integrations/AGENTS.md >> CLAUDE.md   # or AGENTS.md
```

Keep it small: the snippet is an index, not a manual. Resist adding flags to it
— flags belong in the skill reference, where an agent only pays for them when
it needs them.

## 2. Install the skill

A skill is a directory with a `SKILL.md` carrying `name` and `description`
frontmatter. `integrations/skills/olorin` already is one. Point a harness at it
by copy or by symlink (symlink is better: one edit updates every harness).

Global, all projects:

```sh
ln -s /path/to/olorin/integrations/skills/olorin ~/.agents/skills/olorin
ln -s /path/to/olorin/integrations/skills/olorin ~/.claude/skills/olorin
```

Repo-local, travels with the repository:

```sh
mkdir -p .agents/skills
ln -s ../../integrations/skills/olorin .agents/skills/olorin     # from repo root
```

Copy instead of symlink when the target cannot follow links (containers, CI
images, vendored skill farms):

```sh
cp -R integrations/skills/olorin ~/.agents/skills/olorin
```

Verify the harness lists `olorin` under its skills. Common locations:

| harness | skill directory |
|---|---|
| pi | `~/.pi/agent/skills/`, repo `.agents/skills/` |
| Claude Code | `~/.claude/skills/`, repo `.claude/skills/` |
| opencode / Codex / Gemini CLI | `~/.agents/skills/`, repo `.agents/skills/` |

Keep `references/commands.md` beside `SKILL.md`; the skill points at it
relatively so the whole directory moves as one unit.

## 3. Attach the gate to a harness

The snippet tells the agent to run `olor gate`; an attachment is what makes that
decision binding at the harness boundary. Pi 1.7 ships here:

```sh
ln -s /path/to/olorin/integrations/pi/olorin-gate ~/.pi/agent/extensions/olorin-gate
```

It runs `olor gate` on `agent_before_settle`, names runnable, self-held or
unsettled holding stages and asks for at most two forced continuations per
operator instruction. It fails open:
missing binary, timeout, invalid JSON, unregistered repository or any exit other
than 10 leave the session untouched. See
[pi/README.md](pi/README.md), and `make gate-check` to prove the contract
without Pi.

## 4. First run in a repository

```sh
olor status --path .            # read-only; safe anywhere, creates nothing
# Required write attribution also falls back to OLOR_ACTOR, OLOR_SESSION, OLOR_HARNESS.
olor repo register --path . --idempotency-key setup-1 --actor <me> --session <session> --harness <harness>
olor work create --title "<objective>" --repository <REPO> \
  --idempotency-key setup-work-1 --actor <me> --session <session> --harness <harness>
```

After this, `olor status --path .` reports `result.workflow.summary` with
eligible/claimed/stale/submitted counts, and agents can pick up work from there.
For the single-agent two-command path, the role playbooks in
`skills/olorin/SKILL.md` are the short version.

## 5. Local telemetry inspection

Every invocation appends one JSON line to a **local-only** log. Nothing leaves
the machine, the event carries frozen command ids and stable error codes (never
titles, descriptions, reasons, paths, URLs, idempotency keys or raw messages),
and a failure to write it is swallowed — it never touches stdout/stderr or the
exit code.

- Default path: `<state_root>/olorin-telemetry/events.jsonl`, deliberately
  *beside* the SQLite directory. `<state_root>` is `$XDG_STATE_HOME` (else
  `~/.local/state`) on Linux/Unix, `$XDG_STATE_HOME` (else
  `~/Library/Application Support`) on macOS, and `%LOCALAPPDATA%` (else
  `%APPDATA%`) on Windows — so `~/.local/state/olorin-telemetry/events.jsonl` by
  default on Linux, next to `~/.local/state/olorin/olorin.sqlite3`.
- `OLOR_TELEMETRY_LOG=/path/events.jsonl` overrides the path (non-empty,
  non-whitespace only).
- `OLOR_TELEMETRY=0` disables the writer; so do `false`, `off` and `no`
  (trimmed, case-insensitive). Unset or empty leaves it **on** — telemetry is
  opt-out.

Record schema (`schema_version` is frozen at `1`):

```json
{"schema_version":1,"ts_ms":1795366949314,"duration_ms":1,"kind":"parse_error",
 "command":null,"argv_hint":["stage","claim"],"ok":false,"exit_code":2,
 "error_code":"usage","error_reason":null,
 "actor":null,"session":null,"harness":null,"olor_version":"0.3.0"}
```

- `kind` is `command` | `help` | `version` | `parse_error`.
- `command` is the dotted id (`stage.claim`) and is **null** for help, version
  and parse errors — those are identified by `kind`, and parse errors carry
  `argv_hint`, an array of at most the three leading non-flag tokens.
- `error_code` / `error_reason` mirror `error.code` and `error.details.reason`.
- `actor` / `session` / `harness` are populated from the parsed flags or
  `OLOR_ACTOR` / `OLOR_SESSION` / `OLOR_HARNESS` when present (so plain reads
  show `null`, while `olor gate --actor` records `actor`).

Recipes below run against a real log (`jq -s` slurps the JSONL; rotate the file
if it grows large). Non-command events are bucketed by `.kind` (`help`,
`version`, or `parse:<hint>` / `parse:<unknown>` for parse errors whose
`argv_hint` is `null`).

```sh
LOG=${OLOR_TELEMETRY_LOG:-${XDG_STATE_HOME:-$HOME/.local/state}/olorin-telemetry/events.jsonl}

# 1. Which subcommands are actually used (frequency ranking)
jq -sr 'def bucket:
          .command // (if .kind == "parse_error" then
            "parse:" + (if (.argv_hint // [] | length) > 0 then (.argv_hint | join(" ")) else "<unknown>" end)
          else .kind end);
        map(bucket) | group_by(.) | map({command: .[0], n: length})
        | sort_by(-.n) | .[] | "\(.n)\t\(.command)"' "$LOG"

# 2. Usage/parse error rate (exit 2) by command and argv shape
jq -sr 'def bucket:
          .command // (if (.argv_hint // [] | length) > 0 then
            "parse:" + (.argv_hint | join(" "))
          else "parse:<unknown>" end);
        map(select(.kind == "command" or .kind == "parse_error"))
        | group_by(bucket)
        | map({command: (.[0] | bucket),
               total: length, usage_errors: (map(select(.exit_code == 2)) | length)})
        | map(. + {pct: ((.usage_errors / .total * 100) | round)})
        | sort_by(-.usage_errors)
        | .[] | "\(.usage_errors)/\(.total) (\(.pct)%)\t\(.command)"' "$LOG"

# 3. Domain conflicts and transitions (exit 4/5) by error_reason
jq -sr 'map(select(.exit_code == 4 or .exit_code == 5))
        | group_by(.error_reason // .error_code)
        | map({reason: (.[0].error_reason // .[0].error_code), n: length})
        | sort_by(-.n) | .[] | "\(.n)\t\(.reason)"' "$LOG"

# 4. Invocations and error rate by harness and actor
jq -sr 'group_by([.harness, .actor]) | map({harness: .[0].harness,
        actor: .[0].actor, n: length,
        errors: (map(select(.ok == false)) | length)})
        | map(. + {pct: ((.errors / .n * 100) | round)})
        | sort_by(-.n)
        | .[] | "\(.n)\t\(.errors) err (\(.pct)%)\t\(.harness // "-")/\(.actor // "-")"' "$LOG"
```

Read #1 as the pruning list — a subcommand nobody invokes is documentation
weight, not a feature. Read #3 next: a rising `claim_fenced` or
`actor_not_*` count means agents are fighting over state or mislabelling
`--actor`, not that the CLI is broken.

## 6. Keeping the docs honest

`references/commands.md` claims exact flag parity with the binary. When the CLI
changes, re-verify mechanically rather than by eye:

```sh
for c in status gate migrate repo worktree work task stage finding evidence ref; do
  olor "$c" --help
done
```

If a recipe and `olor <cmd> --help` disagree, the binary is right; fix the doc
in the same change.

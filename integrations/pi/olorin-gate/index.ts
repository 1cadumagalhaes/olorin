/**
 * olorin-gate — attach `olor gate` to Pi's last actionable boundary.
 *
 * Pi calls `agent_before_settle` when the run would become idle; returning a
 * `custom_message` entry plus `continue: true` asks for one more request. That
 * is the only point where the ledger's opinion becomes binding on the harness,
 * so the decision `olor gate` already computes (exit 10: runnable work remains)
 * is turned into a message naming the stages.
 *
 * Fail open, always: a missing binary, a timeout, an unregistered repository, a
 * non-10 exit or unparseable JSON all mean "no message, no continuation". This
 * extension must never break a session and never write to stderr.
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

const GATE_BINARY = "olor";
const GATE_TIMEOUT_MS = 1500;
const GATE_WORK_REMAINS = 10;
const GATE_SCHEMA_ERROR = 6;
const MAX_CONTINUATIONS = 2;

/** The only two exit-6 schema codes that are actionable in-session. */
const SCHEMA_REMEDIATION: Record<string, string> = {
  migration_required:
    "olor: the state database needs a schema migration before the gate can run. Run `olor migrate`, then continue.",
  schema_too_new:
    "olor: the state database was written by a newer Olorin schema. Upgrade the `olor` binary, then continue.",
};
/**
 * The identity this adapter acts under. The gate uses it to tell "I still hold a
 * claim" from "a peer is working": the first refuses the stop, the second only
 * reports. Fixed rather than derived, so it works in any harness without the
 * operator exporting anything; `OLOR_ACTOR` overrides it for a session that
 * writes under its own name.
 */
export function resolveGateActor(env: Record<string, string | undefined> = process.env): string {
  const raw = env.OLOR_ACTOR?.trim();
  return raw && raw.length > 0 ? raw : "pi-adapter";
}

export type GateStage = {
  stage_id: string;
  task_id: string;
  title: string;
  required: boolean;
  state: string;
  assignee: string | null;
  holder: string | null;
  claim_age_ms: number | null;
};

export type Gate = {
  can_stop: boolean;
  runnable: GateStage[];
  blocked: GateStage[];
  reason: string;
};

/** What `pi.exec` reports back; kept narrow so `decide` is testable alone. */
export type GateRun = {
  code: number | null;
  stdout: string;
  killed?: boolean;
};

/**
 * The gate decision this run implies, or `null` when this run says nothing.
 *
 * Only exit 10 is a refusal. Exit 0 is a stop, and every other outcome (missing
 * binary, timeout, non-zero exit, invalid JSON, unregistered repository) is a
 * fail-open `null`.
 */
export function decide(run: GateRun): Gate | null {
  if (run.killed) return null;
  if (run.code !== GATE_WORK_REMAINS) return null;

  let payload: unknown;
  try {
    payload = JSON.parse(run.stdout);
  } catch {
    return null;
  }

  const gate = (payload as { result?: { gate?: unknown } } | null)?.result?.gate;
  if (typeof gate !== "object" || gate === null) return null;
  const decision = gate as Gate;
  if (decision.can_stop !== false) return null;
  if (!Array.isArray(decision.runnable) || !Array.isArray(decision.blocked)) {
    return null;
  }
  if (decision.runnable.length === 0 && decision.blocked.length === 0) {
    return null;
  }
  return decision;
}

/**
 * What one gate invocation means for the session.
 *
 * `killed` is checked first, then exit 10 (the unchanged gate decision), then
 * exit 6. Only the two schema codes in {@link SCHEMA_REMEDIATION} are visible;
 * every other exit-6 payload — malformed JSON, a missing `error.code`, a
 * `storage` failure — stays a silent fail-open `null`.
 */
export type GateClassification =
  | { kind: "gate"; gate: Gate }
  | { kind: "schema"; code: "migration_required" | "schema_too_new"; content: string };

export function classifyGateRun(run: GateRun): GateClassification | null {
  if (run.killed) return null;
  if (run.code === GATE_WORK_REMAINS) {
    const gate = decide(run);
    return gate ? { kind: "gate", gate } : null;
  }
  if (run.code !== GATE_SCHEMA_ERROR) return null;
  let payload: unknown;
  try {
    payload = JSON.parse(run.stdout);
  } catch {
    return null;
  }
  const code = (payload as { error?: { code?: unknown } } | null)?.error?.code;
  if (typeof code !== "string") return null;
  const content = SCHEMA_REMEDIATION[code];
  if (!content) return null;
  return { kind: "schema", code: code as "migration_required" | "schema_too_new", content };
}

function humanAge(ms: number | null): string {
  if (ms === null || !Number.isFinite(ms)) return "an unknown time";
  if (ms <= 0) return "0s";
  const minutes = Math.floor(ms / 60_000);
  if (minutes < 1) return `${Math.max(1, Math.floor(ms / 1000))}s`;
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  if (hours < 48) return `${hours}h`;
  return `${Math.floor(hours / 24)}d ${hours % 24}h`;
}

function formatStageLine(stage: GateStage, tag?: string): string {
  const facts = [stage.state];
  if (tag) facts.push(tag);
  facts.push(stage.required ? "required" : "optional");
  if (stage.assignee) facts.push(`assignee ${stage.assignee}`);
  if (stage.holder) {
    facts.push(`held by ${stage.holder} for ${humanAge(stage.claim_age_ms)}`);
  }
  return `- ${stage.stage_id} "${stage.title}" (${facts.join(", ")})`;
}

/** The model-facing message: one line per holding stage, then the exits. */
export function summarize(gate: Gate, actor: string = resolveGateActor()): string {
  const lines = [`olor gate: this turn may not stop yet (${gate.reason}).`];
  let stageLines = 0;
  for (const stage of gate.runnable) {
    lines.push(formatStageLine(stage));
    stageLines += 1;
  }
  for (const stage of gate.blocked) {
    if (stage.state === "claimed" && stage.holder === actor) {
      lines.push(formatStageLine(stage, "your live claim"));
      stageLines += 1;
    }
  }
  const hasUnsettledReason =
    typeof gate.reason === "string" && gate.reason.includes("no deadline or unblock action");
  if (hasUnsettledReason || stageLines === 0) {
    for (const stage of gate.blocked) {
      if (stage.state === "deferred" || stage.state === "externally_blocked") {
        lines.push(formatStageLine(stage, "unsettled"));
        stageLines += 1;
      }
    }
  }
  lines.push(
    "Work one of these now, or make stopping legal: `stage renew`, `stage release`, or `stage submit` a live claim held by this session; " +
      "`stage defer --until`, `stage submit --outcome blocked --blocker-class external --unblock-action \"<exact action>\"`, or `stage accept`.",
  );
  return lines.join("\n");
}

export default function (pi: ExtensionAPI) {
  // A new instruction from the operator is a new chance to be told twice.
  let continuations = 0;
  pi.on("input", (event) => {
    if (event.source !== "extension") continuations = 0;
  });

  pi.on("agent_before_settle", async (event, ctx) => {
    try {
      const actor = resolveGateActor();
      const args = ["gate", "--path", ctx.cwd, "--actor", actor];
      const run = await pi.exec(GATE_BINARY, args, {
        cwd: ctx.cwd,
        timeout: GATE_TIMEOUT_MS,
      });
      const classified = classifyGateRun({
        code: run.code,
        stdout: run.stdout,
        killed: run.killed,
      });
      if (!classified) return;

      if (classified.kind === "schema") {
        // Actionable once, visible to the operator, never a continuation: the
        // session cannot fix a schema mismatch by asking the model again.
        return {
          entries: [
            ...event.entries,
            {
              type: "custom_message" as const,
              customType: "olorin-gate",
              content: classified.content,
              display: true,
            },
          ],
          continue: false,
        };
      }

      const gate = classified.gate;
      const message = {
        type: "custom_message" as const,
        customType: "olorin-gate",
        content: summarize(gate, actor),
        display: false,
      };
      const entries = [...event.entries, message];

      if (continuations >= MAX_CONTINUATIONS) {
        return { entries, continue: false };
      }

      continuations += 1;
      return { entries, continue: true };
    } catch {
      // Fail open: the gate is an attachment, never a blocker.
      return;
    }
  });
}

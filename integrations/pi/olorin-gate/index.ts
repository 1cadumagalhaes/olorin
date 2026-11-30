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
const MAX_CONTINUATIONS = 2;
/**
 * The identity this adapter acts under. The gate uses it to tell "I still hold a
 * claim" from "a peer is working": the first refuses the stop, the second only
 * reports. Fixed rather than derived, so it works in any harness without the
 * operator exporting anything; `OLOR_ACTOR` overrides it for a session that
 * writes under its own name.
 */
const GATE_ACTOR = process.env.OLOR_ACTOR ?? "pi-adapter";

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
  if (!Array.isArray(decision.runnable) || decision.runnable.length === 0) {
    return null;
  }
  return decision;
}

function humanAge(ms: number | null): string {
  if (ms === null || !Number.isFinite(ms)) return "an unknown time";
  const minutes = Math.floor(ms / 60_000);
  if (minutes < 1) return `${Math.max(1, Math.floor(ms / 1000))}s`;
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  if (hours < 48) return `${hours}h`;
  return `${Math.floor(hours / 24)}d ${hours % 24}h`;
}

/** The model-facing message: one line per runnable stage, then the exits. */
export function summarize(gate: Gate): string {
  const lines = [`olor gate: this turn may not stop yet (${gate.reason}).`];
  for (const stage of gate.runnable) {
    const facts = [stage.state, stage.required ? "required" : "optional"];
    if (stage.assignee) facts.push(`assignee ${stage.assignee}`);
    if (stage.holder) {
      facts.push(`held by ${stage.holder} for ${humanAge(stage.claim_age_ms)}`);
    }
    lines.push(`- ${stage.stage_id} "${stage.title}" (${facts.join(", ")})`);
  }
  lines.push(
    "Work one of these now, or make stopping legal: `stage defer --until`, " +
      "`stage submit --outcome blocked --blocker-class external --unblock-action \"<exact action>\"`, " +
      "`stage accept`, or `stage release` a claim this session no longer holds.",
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
      if (continuations >= MAX_CONTINUATIONS) return;
      const args = ["gate", "--path", ctx.cwd, "--actor", GATE_ACTOR];
      const run = await pi.exec(GATE_BINARY, args, {
        cwd: ctx.cwd,
        timeout: GATE_TIMEOUT_MS,
      });
      const gate = decide({ code: run.code, stdout: run.stdout, killed: run.killed });
      if (!gate) return;

      continuations += 1;
      return {
        entries: [
          ...event.entries,
          {
            type: "custom_message" as const,
            customType: "olorin-gate",
            content: summarize(gate),
            display: false,
          },
        ],
        continue: true,
      };
    } catch {
      // Fail open: the gate is an attachment, never a blocker.
      return;
    }
  });
}
